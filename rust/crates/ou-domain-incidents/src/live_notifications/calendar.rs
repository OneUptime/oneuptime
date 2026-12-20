//! External holiday calendar URL normalization, error encoding/parsing, DNS
//! resolution, and RFC 5545 iCalendar (`.ics`) all-day recurrence expansion (`#14417`).

use super::fit;
use crate::schedule_math::HolidayDates;
use crate::state::DomainError;
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc, Weekday};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::IpAddr;
use std::time::Duration as StdDuration;
use url::Url;

/// Maximum external holiday calendar payload size: 5 MiB (`EXTERNAL_CALENDAR_MAX_BYTES`).
pub const MAX_HOLIDAY_CALENDAR_BYTES: usize = 5 * 1024 * 1024;

/// Maximum redirects followed while fetching an external calendar (`EXTERNAL_CALENDAR_MAX_REDIRECTS`).
pub const MAX_HOLIDAY_CALENDAR_REDIRECTS: usize = 3;

/// Maximum length of an external calendar URL (`EXTERNAL_CALENDAR_MAX_LINK_LENGTH`).
pub const MAX_EXTERNAL_CALENDAR_LINK_LENGTH: usize = 2048;

/// Longest single holiday span in days (`HOLIDAY_MAX_LENGTH_IN_DAYS`).
pub const HOLIDAY_MAX_LENGTH_IN_DAYS: i64 = 366;

/// Maximum holidays retained per calendar (`HOLIDAYS_PER_CALENDAR`).
pub const HOLIDAYS_PER_CALENDAR: usize = 1000;

/// Days in the past for recurring calendar expansion (`EXTERNAL_CALENDAR_PAST_DAYS`).
pub const EXTERNAL_CALENDAR_PAST_DAYS: i64 = 90;

/// Days in the future for recurring calendar expansion (`EXTERNAL_CALENDAR_FUTURE_DAYS`).
pub const EXTERNAL_CALENDAR_FUTURE_DAYS: i64 = 365;

/// Recurrence step limits (`EXTERNAL_CALENDAR_MAX_RECURRENCE_STEPS*`).
const MAX_RECURRENCE_STEPS_PER_EVENT: usize = 50_000;
const MAX_RECURRENCE_STEPS_TOTAL: usize = 200_000;

/// Timeout for fetching an external holiday calendar link (`EXTERNAL_CALENDAR_FETCH_TIMEOUT_IN_MS`).
pub(super) const HOLIDAY_CALENDAR_FETCH_TIMEOUT: StdDuration = StdDuration::from_secs(20);

/// Default name for a holiday whose VEVENT has no SUMMARY (`HOLIDAY_DEFAULT_NAME`).
const HOLIDAY_DEFAULT_NAME: &str = "Holiday";

/// Structured error codes shared with the Dashboard's `HolidayCalendarStatus.ts`
/// (`ExternalCalendarReadError`, `#14417` Finding 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalCalendarReadError {
    /// HTTP 404 or 410.
    NotFound,
    /// HTTP 401 or 403.
    AccessDenied,
    /// Any other non-2xx HTTP status.
    ServerError,
    /// DNS or transport failure.
    Unreachable,
    /// Blocked by SSRF policy or invalid URL scheme.
    NotAllowed,
    /// Request timed out.
    Timeout,
    /// Payload exceeded 5 MiB.
    TooLarge,
    /// Exceeded 3 redirects.
    TooManyRedirects,
    /// Not a valid iCalendar payload.
    NotACalendar,
    /// Recurrence expansion exceeded step budget.
    TooComplex,
}

impl ExternalCalendarReadError {
    /// Canonical string code expected by Dashboard `HolidayCalendarStatus.ts`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "NotFound",
            Self::AccessDenied => "AccessDenied",
            Self::ServerError => "ServerError",
            Self::Unreachable => "Unreachable",
            Self::NotAllowed => "NotAllowed",
            Self::Timeout => "Timeout",
            Self::TooLarge => "TooLarge",
            Self::TooManyRedirects => "TooManyRedirects",
            Self::NotACalendar => "NotACalendar",
            Self::TooComplex => "TooComplex",
        }
    }

    /// Parses an exact error code string.
    pub fn from_code(raw: &str) -> Option<Self> {
        match raw.trim() {
            "NotFound" => Some(Self::NotFound),
            "AccessDenied" => Some(Self::AccessDenied),
            "ServerError" => Some(Self::ServerError),
            "Unreachable" => Some(Self::Unreachable),
            "NotAllowed" => Some(Self::NotAllowed),
            "Timeout" => Some(Self::Timeout),
            "TooLarge" => Some(Self::TooLarge),
            "TooManyRedirects" => Some(Self::TooManyRedirects),
            "NotACalendar" => Some(Self::NotACalendar),
            "TooComplex" => Some(Self::TooComplex),
            _ => None,
        }
    }
}

/// Encodes `(error_code, http_status)` inside a `DomainError` message so callers of the
/// `NotificationDispatcher::refresh_holiday_calendar` trait can recover both without breaking
/// the trait signature.
pub(super) fn encode_calendar_read_error(
    code: ExternalCalendarReadError,
    http_status: Option<u16>,
) -> DomainError {
    let text = match http_status {
        Some(status) => format!("{}:{status}", code.as_str()),
        None => code.as_str().to_string(),
    };
    match code {
        ExternalCalendarReadError::NotAllowed
        | ExternalCalendarReadError::TooLarge
        | ExternalCalendarReadError::NotACalendar
        | ExternalCalendarReadError::TooComplex => DomainError::BadData(text),
        _ => DomainError::ServiceUnavailable(text),
    }
}

/// Decodes a `DomainError` returned by `refresh_holiday_calendar` into the exact
/// `ExternalCalendarReadError` code string and optional HTTP status (`#14417` Finding 2).
pub fn parse_calendar_read_error(err: &DomainError) -> (ExternalCalendarReadError, Option<u16>) {
    let msg = err.to_string();
    let trimmed = msg.trim();
    if let Some((code_part, status_part)) = trimmed.split_once(':') {
        if let Some(code) = ExternalCalendarReadError::from_code(code_part) {
            let status = status_part.trim().parse::<u16>().ok();
            return (code, status);
        }
    }
    if let Some(code) = ExternalCalendarReadError::from_code(trimmed) {
        return (code, None);
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("404") || lower.contains("410") {
        return (
            ExternalCalendarReadError::NotFound,
            Some(if lower.contains("410") { 410 } else { 404 }),
        );
    }
    if lower.contains("401") || lower.contains("403") {
        return (
            ExternalCalendarReadError::AccessDenied,
            Some(if lower.contains("401") { 401 } else { 403 }),
        );
    }
    if lower.contains("timeout") || lower.contains("timed out") {
        return (ExternalCalendarReadError::Timeout, None);
    }
    if lower.contains("redirect") {
        return (ExternalCalendarReadError::TooManyRedirects, None);
    }
    if lower.contains("size limit") || lower.contains("too large") {
        return (ExternalCalendarReadError::TooLarge, None);
    }
    if lower.contains("blocked") || lower.contains("not allowed") || lower.contains("disallowed") {
        return (ExternalCalendarReadError::NotAllowed, None);
    }
    if lower.contains("vcalendar") || lower.contains("icalendar") {
        return (ExternalCalendarReadError::NotACalendar, None);
    }
    if lower.contains("complex") || lower.contains("budget") {
        return (ExternalCalendarReadError::TooComplex, None);
    }
    if lower.contains("http ") {
        let status = trimmed
            .split_whitespace()
            .find_map(|tok| tok.trim_end_matches('.').parse::<u16>().ok())
            .filter(|&s| (100..600).contains(&s));
        return (ExternalCalendarReadError::ServerError, status);
    }
    (ExternalCalendarReadError::Unreachable, None)
}

/// Normalizes an external `.ics` calendar URL exactly like Node's
/// `normalizeExternalCalendarLink`: trims whitespace, enforces 2,048-char limit, rewrites
/// `webcal://` and `webcals://` to `https://`, requires `http://` or `https://` with a host,
/// and drops any URL fragment (`#14417` Finding 4).
pub fn normalize_external_calendar_link(value: &str) -> Result<(String, String), &'static str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("Enter the calendar's link.");
    }
    if trimmed.chars().count() > MAX_EXTERNAL_CALENDAR_LINK_LENGTH {
        return Err("The link is longer than 2,048 characters.");
    }
    let rewritten = if let Some(rest) = trimmed
        .strip_prefix("webcal://")
        .or_else(|| trimmed.strip_prefix("WEBCAL://"))
        .or_else(|| trimmed.strip_prefix("webcals://"))
        .or_else(|| trimmed.strip_prefix("WEBCALS://"))
    {
        format!("https://{rest}")
    } else if let Some((scheme, rest)) = trimmed.split_once("://") {
        if scheme.eq_ignore_ascii_case("webcal") || scheme.eq_ignore_ascii_case("webcals") {
            format!("https://{rest}")
        } else {
            trimmed.to_string()
        }
    } else {
        trimmed.to_string()
    };
    let mut parsed = Url::parse(&rewritten).map_err(|_| {
        "This is not a link. Copy the calendar's iCalendar (.ics) address, starting with https:// or webcal://."
    })?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return Err("The link must start with https://, http:// or webcal://.");
    }
    let host = parsed
        .host_str()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .ok_or("This is not a link. Copy the calendar's iCalendar (.ics) address, starting with https:// or webcal://.")?
        .to_ascii_lowercase();
    let host = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    parsed.set_fragment(None);
    Ok((parsed.to_string(), host))
}

pub(super) async fn resolve_url_ips(raw_url: &str) -> Result<Vec<IpAddr>, String> {
    let parsed = Url::parse(raw_url).map_err(|e| format!("Invalid URL: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL is missing a host.".to_string())?;
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let addrs = tokio::net::lookup_host((bare, port))
        .await
        .map_err(|e| format!("Could not resolve host '{bare}': {e}"))?;
    let ips: Vec<IpAddr> = addrs.map(|sa| sa.ip()).collect();
    if ips.is_empty() {
        return Err(format!("DNS returned no addresses for '{bare}'."));
    }
    Ok(ips)
}

// ============================================================================
// RFC 5545 iCalendar (`.ics`) Parser & All-Day Recurrence Expander (#14417)
// ============================================================================

/// Parses an RFC 5545 iCalendar payload into deduplicated, sorted all-day [`HolidayDates`]
/// within the default window around `Utc::now()` (`[today - 90d, today + 365d]`).
pub fn parse_ics_holidays(ics: &str) -> Result<Vec<HolidayDates>, DomainError> {
    parse_ics_holidays_in_window(ics, Utc::now())
}

/// Parses an RFC 5545 iCalendar payload into deduplicated, sorted all-day [`HolidayDates`]
/// within `[now - EXTERNAL_CALENDAR_PAST_DAYS, now + EXTERNAL_CALENDAR_FUTURE_DAYS]`.
///
/// Parity with Node's `ExternalCalendarExpansion` + `HolidayCalendarUtil.fromCalendarEvents`:
/// - Unfolds RFC 5545 continuation lines (leading space/tab) and ignores nested `VALARM`.
/// - Keeps ONLY all-day events (`VALUE=DATE` / `YYYYMMDD`); timed meetings are ignored so a
///   mixed team calendar never turns a 1-hour meeting into a full-day holiday.
/// - Expands `RRULE` (`DAILY`, `WEEKLY`, `MONTHLY`, `YEARLY`, `INTERVAL`, `COUNT`, `UNTIL`,
///   `BYMONTH`, `BYMONTHDAY`, `BYDAY` including nth/negative ordinals like `4TH` / `-1MO`,
///   `BYSETPOS`, `WKST`), `RDATE`, `EXDATE`, `RECURRENCE-ID` overrides, and `STATUS:CANCELLED`.
/// - Enforces step limits (`50_000` per event / `200_000` total -> `TooComplex`), holiday span
///   cap (`<= 366` days), default name (`"Holiday"`), and total cap (`<= 1000`, keeping
///   upcoming holidays first and latest past holidays second).
pub fn parse_ics_holidays_in_window(
    ics: &str,
    now: DateTime<Utc>,
) -> Result<Vec<HolidayDates>, DomainError> {
    let normalized = ics.replace("\r\n", "\n").replace('\r', "\n");
    let mut unfolded: Vec<String> = Vec::new();
    for line in normalized.split('\n') {
        if let Some(rest) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(prev) = unfolded.last_mut() {
                prev.push_str(rest);
                continue;
            }
        }
        unfolded.push(line.to_string());
    }

    let has_vcalendar = unfolded
        .iter()
        .any(|line| line.trim().eq_ignore_ascii_case("BEGIN:VCALENDAR"));
    if !has_vcalendar {
        return Err(encode_calendar_read_error(
            ExternalCalendarReadError::NotACalendar,
            None,
        ));
    }

    let today = now.date_naive();
    let window_start = today - Duration::days(EXTERNAL_CALENDAR_PAST_DAYS);
    let window_end = today + Duration::days(EXTERNAL_CALENDAR_FUTURE_DAYS);

    let mut raw_events: Vec<RawIcsEvent> = Vec::new();
    let mut current: Option<RawIcsEvent> = None;
    let mut nested_depth: usize = 0;

    for raw_line in &unfolded {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.eq_ignore_ascii_case("BEGIN:VEVENT") {
            current = Some(RawIcsEvent::default());
            nested_depth = 0;
            continue;
        }
        let Some(ev) = current.as_mut() else {
            continue;
        };
        if line.eq_ignore_ascii_case("END:VEVENT") {
            if let Some(finished) = current.take() {
                raw_events.push(finished);
            }
            nested_depth = 0;
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("BEGIN:") {
            nested_depth = nested_depth.saturating_add(1);
            continue;
        }
        if upper.starts_with("END:") {
            nested_depth = nested_depth.saturating_sub(1);
            continue;
        }
        if nested_depth > 0 {
            continue;
        }

        let Some((prop_part, value_part)) = line.split_once(':') else {
            continue;
        };
        let mut parts = prop_part.split(';');
        let prop_name = parts.next().unwrap_or("").trim().to_ascii_uppercase();
        let params: Vec<&str> = parts.collect();
        let value = value_part.trim();

        match prop_name.as_str() {
            "UID" => {
                if !value.is_empty() {
                    ev.uid = Some(value.to_string());
                }
            }
            "STATUS" => {
                if value.eq_ignore_ascii_case("CANCELLED") {
                    ev.cancelled = true;
                }
            }
            "DTSTART" => {
                ev.dtstart = parse_ics_temporal(value, &params);
            }
            "DTEND" => {
                ev.dtend = parse_ics_temporal(value, &params);
            }
            "DURATION" => {
                ev.duration = parse_ics_duration(value);
            }
            "SUMMARY" => {
                let unescaped = unescape_ics_text(value);
                let trimmed = unescaped.trim();
                if !trimmed.is_empty() {
                    ev.summary = Some(fit(trimmed, 100));
                }
            }
            "RRULE" => {
                if !value.is_empty() {
                    ev.rrule = Some(value.to_string());
                }
            }
            "RDATE" => {
                for item in value.split(',') {
                    if let Some(IcsTemporal::AllDay(day)) = parse_ics_temporal(item.trim(), &params)
                    {
                        ev.rdates.push(day);
                    }
                }
            }
            "EXDATE" => {
                for item in value.split(',') {
                    if let Some(day) = parse_ics_date_any(item.trim(), &params) {
                        ev.exdates.insert(day);
                    }
                }
            }
            "RECURRENCE-ID" => {
                ev.recurrence_id = parse_ics_date_any(value, &params);
            }
            _ => {}
        }
    }

    // Track (uid, recurrence_day) overrides so master recurrence instances on those dates
    // are replaced (or suppressed if the override has STATUS:CANCELLED).
    let mut overridden_instances: HashSet<(String, NaiveDate)> = HashSet::new();
    for ev in &raw_events {
        if let (Some(uid), Some(rec_day)) = (&ev.uid, ev.recurrence_id) {
            overridden_instances.insert((uid.clone(), rec_day));
        }
    }

    let mut total_steps: usize = 0;
    let mut expanded: Vec<(NaiveDate, NaiveDate, String)> = Vec::new();

    for ev in &raw_events {
        if ev.cancelled {
            continue;
        }
        // Only all-day events represent holidays; timed meetings are skipped (#14417 Finding 2).
        let Some(IcsTemporal::AllDay(start_day)) = ev.dtstart else {
            continue;
        };
        let span_days = compute_all_day_span_days(start_day, ev.dtend, ev.duration);
        let name = ev
            .summary
            .clone()
            .unwrap_or_else(|| HOLIDAY_DEFAULT_NAME.to_string());

        let mut start_dates: BTreeSet<NaiveDate> = BTreeSet::new();
        if let Some(ref rrule_str) = ev.rrule {
            if let Some(rule) = IcsRrule::parse(rrule_str) {
                let occs = expand_rrule_all_day(
                    start_day,
                    &rule,
                    window_start - Duration::days(span_days),
                    window_end,
                    &mut total_steps,
                )?;
                for d in occs {
                    start_dates.insert(d);
                }
            } else {
                start_dates.insert(start_day);
            }
        } else {
            start_dates.insert(start_day);
        }

        for &rd in &ev.rdates {
            start_dates.insert(rd);
        }

        for d in start_dates {
            if ev.exdates.contains(&d) {
                continue;
            }
            if ev.recurrence_id.is_none() {
                if let Some(ref uid) = ev.uid {
                    if overridden_instances.contains(&(uid.clone(), d)) {
                        continue;
                    }
                }
            }
            let end_day = d + Duration::days(span_days);
            // Keep occurrences intersecting [window_start, window_end].
            if end_day < window_start || d > window_end {
                continue;
            }
            expanded.push((d, end_day, name.clone()));
        }
    }

    expanded.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    expanded.dedup();

    // Enforce HOLIDAYS_PER_CALENDAR (1,000): keep upcoming (ends_on >= today) first,
    // then the most recent past holidays if room remains.
    if expanded.len() > HOLIDAYS_PER_CALENDAR {
        let mut upcoming: Vec<(NaiveDate, NaiveDate, String)> = Vec::new();
        let mut past: Vec<(NaiveDate, NaiveDate, String)> = Vec::new();
        for item in expanded {
            if item.1 >= today {
                upcoming.push(item);
            } else {
                past.push(item);
            }
        }
        upcoming.truncate(HOLIDAYS_PER_CALENDAR);
        let remaining = HOLIDAYS_PER_CALENDAR.saturating_sub(upcoming.len());
        if remaining > 0 && !past.is_empty() {
            let skip = past.len().saturating_sub(remaining);
            upcoming.extend(past.into_iter().skip(skip));
        }
        upcoming.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        expanded = upcoming;
    }

    let holidays = expanded
        .into_iter()
        .map(|(s, e, name)| HolidayDates {
            name: Some(name),
            starts_on: s.format("%Y-%m-%d").to_string(),
            ends_on: e.format("%Y-%m-%d").to_string(),
        })
        .collect();
    Ok(holidays)
}

#[derive(Debug, Default)]
struct RawIcsEvent {
    uid: Option<String>,
    cancelled: bool,
    dtstart: Option<IcsTemporal>,
    dtend: Option<IcsTemporal>,
    duration: Option<Duration>,
    summary: Option<String>,
    rrule: Option<String>,
    rdates: Vec<NaiveDate>,
    exdates: HashSet<NaiveDate>,
    recurrence_id: Option<NaiveDate>,
}

#[derive(Debug, Clone, Copy)]
enum IcsTemporal {
    AllDay(NaiveDate),
    DateTime(DateTime<Utc>),
}

/// Returns inclusive day offset (`0` for a 1-day holiday), clamped to `[0, HOLIDAY_MAX_LENGTH_IN_DAYS - 1]`.
fn compute_all_day_span_days(
    start_day: NaiveDate,
    end: Option<IcsTemporal>,
    duration: Option<Duration>,
) -> i64 {
    let midnight = |d: NaiveDate| NaiveDateTime::from(d).and_utc();
    let inclusive_end = match (end, duration) {
        (Some(IcsTemporal::AllDay(end_day)), _) => {
            let prev = end_day.pred_opt().unwrap_or(start_day);
            prev.max(start_day)
        }
        (Some(IcsTemporal::DateTime(end_dt)), _) => {
            let prev = (end_dt - Duration::nanoseconds(1)).date_naive();
            prev.max(start_day)
        }
        (None, Some(dur)) if dur > Duration::zero() => {
            let end_dt = ou_tz::later(midnight(start_day), Some(dur));
            (end_dt - Duration::nanoseconds(1))
                .date_naive()
                .max(start_day)
        }
        _ => start_day,
    };
    let max_offset = HOLIDAY_MAX_LENGTH_IN_DAYS - 1;
    (inclusive_end - start_day).num_days().clamp(0, max_offset)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RruleFreq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Clone, Copy)]
struct ByDaySpec {
    ordinal: Option<i32>,
    weekday: Weekday,
}

#[derive(Debug, Clone)]
struct IcsRrule {
    freq: RruleFreq,
    interval: u32,
    count: Option<usize>,
    until: Option<NaiveDate>,
    by_month: Vec<u32>,
    by_month_day: Vec<i32>,
    by_day: Vec<ByDaySpec>,
    by_set_pos: Vec<i32>,
    wkst: Weekday,
}

/// The longest interval a repeat is read with, in its own unit: days for two thousand years and
/// more. A calendar is somebody else's file, and may say any number.
const MAX_RRULE_INTERVAL: u32 = 1_000_000;

impl IcsRrule {
    fn parse(raw: &str) -> Option<Self> {
        let mut freq: Option<RruleFreq> = None;
        let mut interval: u32 = 1;
        let mut count: Option<usize> = None;
        let mut until: Option<NaiveDate> = None;
        let mut by_month: Vec<u32> = Vec::new();
        let mut by_month_day: Vec<i32> = Vec::new();
        let mut by_day: Vec<ByDaySpec> = Vec::new();
        let mut by_set_pos: Vec<i32> = Vec::new();
        let mut wkst = Weekday::Mon;

        for part in raw.split(';') {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_uppercase();
            let val = v.trim();
            match key.as_str() {
                "FREQ" => {
                    freq = match val.to_ascii_uppercase().as_str() {
                        "DAILY" => Some(RruleFreq::Daily),
                        "WEEKLY" => Some(RruleFreq::Weekly),
                        "MONTHLY" => Some(RruleFreq::Monthly),
                        "YEARLY" => Some(RruleFreq::Yearly),
                        _ => None,
                    };
                }
                "INTERVAL" => {
                    if let Ok(n) = val.parse::<u32>() {
                        if n >= 1 {
                            interval = n.min(MAX_RRULE_INTERVAL);
                        }
                    }
                }
                "COUNT" => {
                    if let Ok(n) = val.parse::<usize>() {
                        count = Some(n);
                    }
                }
                "UNTIL" => {
                    until = parse_ics_date_any(val, &[]);
                }
                "BYMONTH" => {
                    for tok in val.split(',') {
                        if let Ok(m) = tok.trim().parse::<u32>() {
                            if (1..=12).contains(&m) {
                                by_month.push(m);
                            }
                        }
                    }
                }
                "BYMONTHDAY" => {
                    for tok in val.split(',') {
                        if let Ok(d) = tok.trim().parse::<i32>() {
                            if d != 0 && (-31..=31).contains(&d) {
                                by_month_day.push(d);
                            }
                        }
                    }
                }
                "BYDAY" => {
                    for tok in val.split(',') {
                        if let Some(spec) = parse_byday(tok.trim()) {
                            by_day.push(spec);
                        }
                    }
                }
                "BYSETPOS" => {
                    for tok in val.split(',') {
                        if let Ok(p) = tok.trim().parse::<i32>() {
                            if p != 0 {
                                by_set_pos.push(p);
                            }
                        }
                    }
                }
                "WKST" => {
                    if let Some(w) = parse_weekday_two(val) {
                        wkst = w;
                    }
                }
                _ => {}
            }
        }

        Some(Self {
            freq: freq?,
            interval,
            count,
            until,
            by_month,
            by_month_day,
            by_day,
            by_set_pos,
            wkst,
        })
    }
}

fn parse_weekday_two(s: &str) -> Option<Weekday> {
    match s.trim().to_ascii_uppercase().as_str() {
        "MO" => Some(Weekday::Mon),
        "TU" => Some(Weekday::Tue),
        "WE" => Some(Weekday::Wed),
        "TH" => Some(Weekday::Thu),
        "FR" => Some(Weekday::Fri),
        "SA" => Some(Weekday::Sat),
        "SU" => Some(Weekday::Sun),
        _ => None,
    }
}

fn parse_byday(tok: &str) -> Option<ByDaySpec> {
    let upper = tok.trim().to_ascii_uppercase();
    if upper.len() < 2 {
        return None;
    }
    let split_at = upper.len() - 2;
    let (ord_str, day_str) = upper.split_at(split_at);
    let weekday = parse_weekday_two(day_str)?;
    let ordinal = if ord_str.is_empty() {
        None
    } else {
        let n = ord_str.parse::<i32>().ok()?;
        if n == 0 || !(-53..=53).contains(&n) {
            return None;
        }
        Some(n)
    };
    Some(ByDaySpec { ordinal, weekday })
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (next_y, next_m) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return 30;
    };
    let Some(next_first) = NaiveDate::from_ymd_opt(next_y, next_m, 1) else {
        return 30;
    };
    (next_first - first).num_days().max(28) as u32
}

fn resolve_month_days(year: i32, month: u32, by_month_day: &[i32]) -> Vec<NaiveDate> {
    let dim = days_in_month(year, month) as i32;
    let mut out = BTreeSet::new();
    for &md in by_month_day {
        let day = if md > 0 { md } else { dim + 1 + md };
        if (1..=dim).contains(&day) {
            if let Some(d) = NaiveDate::from_ymd_opt(year, month, day as u32) {
                out.insert(d);
            }
        }
    }
    out.into_iter().collect()
}

fn resolve_byday_in_month(year: i32, month: u32, specs: &[ByDaySpec]) -> Vec<NaiveDate> {
    let dim = days_in_month(year, month);
    let mut by_wd: HashMap<Weekday, Vec<NaiveDate>> = HashMap::new();
    for d in 1..=dim {
        if let Some(date) = NaiveDate::from_ymd_opt(year, month, d) {
            by_wd.entry(date.weekday()).or_default().push(date);
        }
    }
    let mut out = BTreeSet::new();
    for spec in specs {
        let Some(list) = by_wd.get(&spec.weekday) else {
            continue;
        };
        match spec.ordinal {
            None => {
                for &d in list {
                    out.insert(d);
                }
            }
            Some(ord) if ord > 0 => {
                if let Some(&d) = list.get((ord - 1) as usize) {
                    out.insert(d);
                }
            }
            Some(ord) => {
                let back = (-ord) as usize;
                if back > 0 && back <= list.len() {
                    out.insert(list[list.len() - back]);
                }
            }
        }
    }
    out.into_iter().collect()
}

fn resolve_byday_in_year(year: i32, specs: &[ByDaySpec]) -> Vec<NaiveDate> {
    let mut by_wd: HashMap<Weekday, Vec<NaiveDate>> = HashMap::new();
    let Some(mut cur) = NaiveDate::from_ymd_opt(year, 1, 1) else {
        return Vec::new();
    };
    while cur.year() == year {
        by_wd.entry(cur.weekday()).or_default().push(cur);
        let Some(next) = cur.succ_opt() else {
            break;
        };
        cur = next;
    }
    let mut out = BTreeSet::new();
    for spec in specs {
        let Some(list) = by_wd.get(&spec.weekday) else {
            continue;
        };
        match spec.ordinal {
            None => {
                for &d in list {
                    out.insert(d);
                }
            }
            Some(ord) if ord > 0 => {
                if let Some(&d) = list.get((ord - 1) as usize) {
                    out.insert(d);
                }
            }
            Some(ord) => {
                let back = (-ord) as usize;
                if back > 0 && back <= list.len() {
                    out.insert(list[list.len() - back]);
                }
            }
        }
    }
    out.into_iter().collect()
}

fn apply_bysetpos(dates: Vec<NaiveDate>, by_set_pos: &[i32]) -> Vec<NaiveDate> {
    if by_set_pos.is_empty() || dates.is_empty() {
        return dates;
    }
    let mut out = BTreeSet::new();
    let len = dates.len();
    for &pos in by_set_pos {
        if pos > 0 {
            if let Some(&d) = dates.get((pos - 1) as usize) {
                out.insert(d);
            }
        } else if pos < 0 {
            let back = (-pos) as usize;
            if back > 0 && back <= len {
                out.insert(dates[len - back]);
            }
        }
    }
    out.into_iter().collect()
}

fn week_start_for(date: NaiveDate, wkst: Weekday) -> NaiveDate {
    let cur = date.weekday().num_days_from_monday() as i64;
    let start = wkst.num_days_from_monday() as i64;
    let diff = (cur - start).rem_euclid(7);
    date - Duration::days(diff)
}

fn expand_rrule_all_day(
    dtstart: NaiveDate,
    rule: &IcsRrule,
    window_start: NaiveDate,
    window_end: NaiveDate,
    total_steps: &mut usize,
) -> Result<Vec<NaiveDate>, DomainError> {
    let hard_end = match rule.until {
        Some(u) => u.min(window_end),
        None => window_end,
    };
    if dtstart > hard_end {
        return Ok(Vec::new());
    }
    let mut out: Vec<NaiveDate> = Vec::new();
    let mut emitted_count: usize = 0;
    let mut event_steps: usize = 0;

    let tick_step = |ev: &mut usize, tot: &mut usize| -> Result<(), DomainError> {
        *ev += 1;
        *tot += 1;
        if *ev > MAX_RECURRENCE_STEPS_PER_EVENT || *tot > MAX_RECURRENCE_STEPS_TOTAL {
            return Err(encode_calendar_read_error(
                ExternalCalendarReadError::TooComplex,
                None,
            ));
        }
        Ok(())
    };

    match rule.freq {
        RruleFreq::Daily => {
            let mut cur = dtstart;
            // Fast-forward only when COUNT is not set so COUNT remains exact.
            if rule.count.is_none() && cur < window_start {
                let gap = (window_start - cur).num_days();
                let step = i64::from(rule.interval);
                let jumps = gap / step;
                cur += Duration::days(jumps * step);
            }
            while cur <= hard_end {
                tick_step(&mut event_steps, total_steps)?;
                let matches_month =
                    rule.by_month.is_empty() || rule.by_month.contains(&cur.month());
                let matches_mday = rule.by_month_day.is_empty() || {
                    let dim = days_in_month(cur.year(), cur.month()) as i32;
                    let d = cur.day() as i32;
                    rule.by_month_day
                        .iter()
                        .any(|&md| (md > 0 && md == d) || (md < 0 && dim + 1 + md == d))
                };
                let matches_day = rule.by_day.is_empty()
                    || rule.by_day.iter().any(|b| b.weekday == cur.weekday());
                if matches_month && matches_mday && matches_day {
                    emitted_count += 1;
                    if cur >= window_start {
                        out.push(cur);
                    }
                    if rule.count.is_some_and(|c| emitted_count >= c) {
                        break;
                    }
                }
                cur += Duration::days(i64::from(rule.interval));
            }
        }
        RruleFreq::Weekly => {
            let mut wk = week_start_for(dtstart, rule.wkst);
            let weekdays: Vec<Weekday> = if rule.by_day.is_empty() {
                vec![dtstart.weekday()]
            } else {
                rule.by_day.iter().map(|b| b.weekday).collect()
            };
            if rule.count.is_none() && wk + Duration::days(6) < window_start {
                let gap_weeks = (window_start - wk).num_days() / 7;
                let step = i64::from(rule.interval);
                let jumps = (gap_weeks / step).saturating_sub(1);
                wk += Duration::days(jumps * step * 7);
            }
            while wk <= hard_end {
                tick_step(&mut event_steps, total_steps)?;
                let mut period_dates: Vec<NaiveDate> = Vec::new();
                for offset in 0..7 {
                    let cand = wk + Duration::days(offset);
                    if !weekdays.contains(&cand.weekday()) {
                        continue;
                    }
                    if !rule.by_month.is_empty() && !rule.by_month.contains(&cand.month()) {
                        continue;
                    }
                    period_dates.push(cand);
                }
                period_dates.sort();
                period_dates.dedup();
                let period_dates = apply_bysetpos(period_dates, &rule.by_set_pos);
                for cand in period_dates {
                    if cand < dtstart {
                        continue;
                    }
                    if cand > hard_end {
                        return Ok(out);
                    }
                    emitted_count += 1;
                    if cand >= window_start {
                        out.push(cand);
                    }
                    if rule.count.is_some_and(|c| emitted_count >= c) {
                        return Ok(out);
                    }
                }
                wk += Duration::days(i64::from(rule.interval) * 7);
            }
        }
        RruleFreq::Monthly => {
            let mut year = dtstart.year();
            let mut month = dtstart.month() as i32;
            if rule.count.is_none() && year < window_start.year() {
                let start_total = year * 12 + (month - 1);
                let win_total = window_start.year() * 12 + (window_start.month() as i32 - 1);
                let gap = (win_total - start_total).max(0);
                let step = rule.interval as i32;
                let jumps = (gap / step).saturating_sub(1);
                let jumped = start_total + jumps * step;
                year = jumped.div_euclid(12);
                month = jumped.rem_euclid(12) + 1;
            }
            loop {
                tick_step(&mut event_steps, total_steps)?;
                let Some(month_first) = NaiveDate::from_ymd_opt(year, month as u32, 1) else {
                    break;
                };
                if month_first > hard_end {
                    break;
                }
                if rule.by_month.is_empty() || rule.by_month.contains(&(month as u32)) {
                    let mut cands: Vec<NaiveDate> =
                        if !rule.by_day.is_empty() && !rule.by_month_day.is_empty() {
                            let md_set: HashSet<NaiveDate> =
                                resolve_month_days(year, month as u32, &rule.by_month_day)
                                    .into_iter()
                                    .collect();
                            resolve_byday_in_month(year, month as u32, &rule.by_day)
                                .into_iter()
                                .filter(|d| md_set.contains(d))
                                .collect()
                        } else if !rule.by_day.is_empty() {
                            resolve_byday_in_month(year, month as u32, &rule.by_day)
                        } else if !rule.by_month_day.is_empty() {
                            resolve_month_days(year, month as u32, &rule.by_month_day)
                        } else {
                            NaiveDate::from_ymd_opt(year, month as u32, dtstart.day())
                                .into_iter()
                                .collect()
                        };
                    cands.sort();
                    cands.dedup();
                    let cands = apply_bysetpos(cands, &rule.by_set_pos);
                    for cand in cands {
                        if cand < dtstart {
                            continue;
                        }
                        if cand > hard_end {
                            return Ok(out);
                        }
                        emitted_count += 1;
                        if cand >= window_start {
                            out.push(cand);
                        }
                        if rule.count.is_some_and(|c| emitted_count >= c) {
                            return Ok(out);
                        }
                    }
                }
                let next_total = year * 12 + (month - 1) + rule.interval as i32;
                year = next_total.div_euclid(12);
                month = next_total.rem_euclid(12) + 1;
            }
        }
        RruleFreq::Yearly => {
            let mut year = dtstart.year();
            if rule.count.is_none() && year < window_start.year() {
                let gap = window_start.year() - year;
                let step = rule.interval as i32;
                let jumps = (gap / step).saturating_sub(1);
                year += jumps * step;
            }
            while year <= hard_end.year() {
                tick_step(&mut event_steps, total_steps)?;
                let mut cands: Vec<NaiveDate> = Vec::new();
                if !rule.by_month.is_empty() {
                    let mut months = rule.by_month.clone();
                    months.sort();
                    months.dedup();
                    for m in months {
                        let month_cands =
                            if !rule.by_day.is_empty() && !rule.by_month_day.is_empty() {
                                let md_set: HashSet<NaiveDate> =
                                    resolve_month_days(year, m, &rule.by_month_day)
                                        .into_iter()
                                        .collect();
                                resolve_byday_in_month(year, m, &rule.by_day)
                                    .into_iter()
                                    .filter(|d| md_set.contains(d))
                                    .collect()
                            } else if !rule.by_day.is_empty() {
                                resolve_byday_in_month(year, m, &rule.by_day)
                            } else if !rule.by_month_day.is_empty() {
                                resolve_month_days(year, m, &rule.by_month_day)
                            } else {
                                NaiveDate::from_ymd_opt(year, m, dtstart.day())
                                    .into_iter()
                                    .collect()
                            };
                        cands.extend(month_cands);
                    }
                } else if !rule.by_day.is_empty() {
                    if rule.by_month_day.is_empty() {
                        cands.extend(resolve_byday_in_year(year, &rule.by_day));
                    } else {
                        let md_set: HashSet<NaiveDate> =
                            resolve_month_days(year, dtstart.month(), &rule.by_month_day)
                                .into_iter()
                                .collect();
                        cands.extend(
                            resolve_byday_in_month(year, dtstart.month(), &rule.by_day)
                                .into_iter()
                                .filter(|d| md_set.contains(d)),
                        );
                    }
                } else if !rule.by_month_day.is_empty() {
                    cands.extend(resolve_month_days(
                        year,
                        dtstart.month(),
                        &rule.by_month_day,
                    ));
                } else if let Some(d) =
                    NaiveDate::from_ymd_opt(year, dtstart.month(), dtstart.day())
                {
                    cands.push(d);
                }

                cands.sort();
                cands.dedup();
                let cands = apply_bysetpos(cands, &rule.by_set_pos);
                for cand in cands {
                    if cand < dtstart {
                        continue;
                    }
                    if cand > hard_end {
                        return Ok(out);
                    }
                    emitted_count += 1;
                    if cand >= window_start {
                        out.push(cand);
                    }
                    if rule.count.is_some_and(|c| emitted_count >= c) {
                        return Ok(out);
                    }
                }
                year += rule.interval as i32;
            }
        }
    }

    Ok(out)
}

fn parse_ics_date_any(value: &str, params: &[&str]) -> Option<NaiveDate> {
    match parse_ics_temporal(value, params)? {
        IcsTemporal::AllDay(d) => Some(d),
        IcsTemporal::DateTime(dt) => Some(dt.date_naive()),
    }
}

fn parse_ics_temporal(value: &str, params: &[&str]) -> Option<IcsTemporal> {
    let is_date_param = params
        .iter()
        .any(|p| p.trim().eq_ignore_ascii_case("VALUE=DATE"));

    if is_date_param || (value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit())) {
        let day = NaiveDate::parse_from_str(value, "%Y%m%d").ok()?;
        return Some(IcsTemporal::AllDay(day));
    }

    if let Some(stripped) = value.strip_suffix('Z').or_else(|| value.strip_suffix('z')) {
        let naive = NaiveDateTime::parse_from_str(stripped, "%Y%m%dT%H%M%S").ok()?;
        return Some(IcsTemporal::DateTime(Utc.from_utc_datetime(&naive)));
    }

    if let Ok(naive) = NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S") {
        return Some(IcsTemporal::DateTime(Utc.from_utc_datetime(&naive)));
    }

    None
}

/// Parses an RFC 5545 positive duration like `P1D`, `P2W`, `PT8H30M`, `P1DT12H`.
fn parse_ics_duration(raw: &str) -> Option<Duration> {
    let trimmed = raw.trim();
    if trimmed.starts_with('-') {
        return None;
    }
    let body = trimmed
        .strip_prefix('+')
        .unwrap_or(trimmed)
        .strip_prefix('P')
        .or_else(|| trimmed.strip_prefix('p'))?;
    if body.is_empty() {
        return None;
    }
    let mut in_time = false;
    let mut num_buf = String::new();
    let mut total_secs: i64 = 0;
    let mut parsed_any = false;
    for ch in body.chars() {
        if ch == 'T' || ch == 't' {
            in_time = true;
            continue;
        }
        if ch.is_ascii_digit() {
            num_buf.push(ch);
            continue;
        }
        let n: i64 = num_buf.parse().ok()?;
        num_buf.clear();
        let unit_secs = match (in_time, ch.to_ascii_uppercase()) {
            (false, 'W') => 7 * 86_400,
            (false, 'D') => 86_400,
            (true, 'H') => 3_600,
            (true, 'M') => 60,
            (true, 'S') => 1,
            _ => return None,
        };
        total_secs = total_secs.checked_add(n.checked_mul(unit_secs)?)?;
        parsed_any = true;
    }
    if !parsed_any || !num_buf.is_empty() {
        return None;
    }
    Duration::try_seconds(total_secs)
}

fn unescape_ics_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push(' '),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(ch);
        }
    }
    out
}
