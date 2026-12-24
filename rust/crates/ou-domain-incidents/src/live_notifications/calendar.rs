//! External holiday calendar URL normalization, error encoding/parsing, DNS
//! resolution, and RFC 5545 iCalendar (`.ics`) all-day holiday extraction backed by
//! [`ou_ical`] (`#14417`, `#16177`).

use super::fit;
use crate::schedule_math::HolidayDates;
use crate::state::DomainError;
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use ou_config::{should_block_private_addresses, EnvSource};
use ou_http_kit::ssrf::{SsrfError, SsrfPolicy};
use ou_ical::{CalendarError, Limits, Window};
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

/// Where a server with these settings reads a holiday calendar from: never from this machine or
/// a cloud's metadata service, and from its own network only where private addresses are not
/// blocked for everyone (`DataSourceEgressGuard`, `#14417` Finding 2).
pub(super) fn calendar_policy(env: &EnvSource, billing_enabled: bool) -> SsrfPolicy {
    let block_private = should_block_private_addresses(env, billing_enabled, &mut Vec::new());
    SsrfPolicy {
        allow_private_networks: !block_private,
        opaque_errors: block_private,
        ..SsrfPolicy::default()
    }
}

/// What a calendar's row keeps of a refusal of its address (`fromGuardError`).
fn calendar_refusal(refusal: &SsrfError) -> DomainError {
    let error = match refusal {
        SsrfError::ResolutionFailed(_) | SsrfError::Unreachable => {
            ExternalCalendarReadError::Unreachable
        }
        SsrfError::Blocked(_) | SsrfError::InvalidUrl(_) | SsrfError::DisallowedProtocol(_) => {
            ExternalCalendarReadError::NotAllowed
        }
    };
    encode_calendar_read_error(error, None)
}

/// A calendar's link, and the addresses its server may be reached at. What the link itself shows
/// is checked before its name is looked up: the answer is then the same whether the name exists
/// or not.
pub(super) async fn calendar_server(
    policy: &SsrfPolicy,
    link: &str,
) -> Result<(Url, Vec<IpAddr>), DomainError> {
    let refused = |refusal: SsrfError| calendar_refusal(&refusal);
    policy.validate_url(link).map_err(refused)?;
    let addresses = resolve_url_ips(link)
        .await
        .map_err(|_| encode_calendar_read_error(ExternalCalendarReadError::Unreachable, None))?;
    let url = policy
        .validate_url_and_ips(link, &addresses)
        .map_err(refused)?;
    Ok((url, addresses))
}

async fn resolve_url_ips(raw_url: &str) -> Result<Vec<IpAddr>, String> {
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
// Holiday Extraction over `ou-ical` (#14417, #16177)
// ============================================================================

/// Parses an RFC 5545 iCalendar payload into deduplicated, sorted all-day [`HolidayDates`]
/// within the default window around `Utc::now()` (`[today - 90d, today + 365d]`).
pub fn parse_ics_holidays(ics: &str) -> Result<Vec<HolidayDates>, DomainError> {
    parse_ics_holidays_in_window(ics, Utc::now())
}

/// Parses an RFC 5545 iCalendar payload via [`ou_ical::read_events`] into deduplicated, sorted
/// all-day [`HolidayDates`] within `[now - EXTERNAL_CALENDAR_PAST_DAYS, now + EXTERNAL_CALENDAR_FUTURE_DAYS]`.
///
/// Parity with Node's `ExternalCalendarExpansion` + `HolidayCalendarUtil.fromCalendarEvents`:
/// - Delegates RFC 5545 unfolding, `VTIMEZONE` / IANA DST handling, `RRULE` / `RDATE` / `EXDATE`,
///   `RECURRENCE-ID` overrides, `STATUS:CANCELLED`, and step budgeting to [`ou_ical`].
/// - Keeps ONLY all-day events (`is_all_day`); timed meetings are ignored so a mixed team
///   calendar never turns a 1-hour meeting into a full-day holiday.
/// - Applies holiday span cap (`<= 366` days), default name (`"Holiday"`), title cap (`<= 100`
///   chars), and total cap (`<= 1000`, keeping upcoming holidays first and latest past holidays
///   second).
pub fn parse_ics_holidays_in_window(
    ics: &str,
    now: DateTime<Utc>,
) -> Result<Vec<HolidayDates>, DomainError> {
    let today = now.date_naive();
    let window_start = today - Duration::days(EXTERNAL_CALENDAR_PAST_DAYS);
    let window_end = today + Duration::days(EXTERNAL_CALENDAR_FUTURE_DAYS);
    let window = Window {
        starts_at: window_start.and_time(NaiveTime::MIN).and_utc(),
        ends_at: (window_end + Duration::days(1))
            .and_time(NaiveTime::MIN)
            .and_utc(),
    };
    let limits = Limits {
        max_events: usize::MAX,
        max_title_length: 100,
        ..Limits::default()
    };

    let calendar_events = ou_ical::read_events(ics, now, window, &limits).map_err(|err| {
        let code = match err {
            CalendarError::NotACalendar => ExternalCalendarReadError::NotACalendar,
            CalendarError::TooComplex => ExternalCalendarReadError::TooComplex,
        };
        encode_calendar_read_error(code, None)
    })?;

    let max_offset = HOLIDAY_MAX_LENGTH_IN_DAYS - 1;
    let mut expanded: Vec<(NaiveDate, NaiveDate, String)> = calendar_events
        .events
        .into_iter()
        .filter(|ev| ev.is_all_day)
        .filter_map(|ev| {
            let start_day = ev.starts_at.date_naive();
            let raw_end = ev
                .ends_at
                .date_naive()
                .pred_opt()
                .unwrap_or(start_day)
                .max(start_day);
            let span_days = (raw_end - start_day).num_days().clamp(0, max_offset);
            let end_day = start_day + Duration::days(span_days);
            if end_day < window_start || start_day > window_end {
                return None;
            }
            let trimmed = ev.title.trim();
            let name = if trimmed.is_empty() {
                HOLIDAY_DEFAULT_NAME.to_string()
            } else {
                fit(trimmed, 100)
            };
            Some((start_day, end_day, name))
        })
        .collect();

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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn calendar_read_error_codes_encode_and_parse_every_variant_and_heuristic() {
        let all = [
            ExternalCalendarReadError::NotFound,
            ExternalCalendarReadError::AccessDenied,
            ExternalCalendarReadError::ServerError,
            ExternalCalendarReadError::Unreachable,
            ExternalCalendarReadError::NotAllowed,
            ExternalCalendarReadError::Timeout,
            ExternalCalendarReadError::TooLarge,
            ExternalCalendarReadError::TooManyRedirects,
            ExternalCalendarReadError::NotACalendar,
            ExternalCalendarReadError::TooComplex,
        ];
        for code in all {
            assert_eq!(
                ExternalCalendarReadError::from_code(code.as_str()),
                Some(code)
            );
            let enc = encode_calendar_read_error(code, None);
            assert_eq!(parse_calendar_read_error(&enc), (code, None));
            let enc_status = encode_calendar_read_error(code, Some(503));
            assert_eq!(parse_calendar_read_error(&enc_status), (code, Some(503)));
        }
        assert_eq!(ExternalCalendarReadError::from_code("unknown"), None);

        // Heuristic fallback parsing for freeform DomainError messages
        let cases = [
            (
                "server returned 404",
                ExternalCalendarReadError::NotFound,
                Some(404),
            ),
            ("gone 410", ExternalCalendarReadError::NotFound, Some(410)),
            (
                "auth failed 401",
                ExternalCalendarReadError::AccessDenied,
                Some(401),
            ),
            (
                "forbidden 403",
                ExternalCalendarReadError::AccessDenied,
                Some(403),
            ),
            (
                "request timed out",
                ExternalCalendarReadError::Timeout,
                None,
            ),
            (
                "too many redirects",
                ExternalCalendarReadError::TooManyRedirects,
                None,
            ),
            (
                "exceeds size limit",
                ExternalCalendarReadError::TooLarge,
                None,
            ),
            (
                "host is disallowed",
                ExternalCalendarReadError::NotAllowed,
                None,
            ),
            (
                "missing vcalendar header",
                ExternalCalendarReadError::NotACalendar,
                None,
            ),
            (
                "recurrence budget exceeded",
                ExternalCalendarReadError::TooComplex,
                None,
            ),
            (
                "upstream HTTP 502.",
                ExternalCalendarReadError::ServerError,
                Some(502),
            ),
            (
                "connection reset",
                ExternalCalendarReadError::Unreachable,
                None,
            ),
        ];
        for (msg, expected_code, expected_status) in cases {
            let err = DomainError::ServiceUnavailable(msg.to_string());
            assert_eq!(
                parse_calendar_read_error(&err),
                (expected_code, expected_status)
            );
        }
    }

    #[test]
    fn normalize_external_calendar_link_handles_webcal_fragments_ports_and_rejections() {
        assert!(normalize_external_calendar_link("   ").is_err());
        assert!(normalize_external_calendar_link(&format!(
            "https://example.com/{}",
            "a".repeat(MAX_EXTERNAL_CALENDAR_LINK_LENGTH)
        ))
        .is_err());
        assert!(normalize_external_calendar_link("ftp://example.com/cal.ics").is_err());
        assert!(normalize_external_calendar_link("not a url").is_err());

        assert_eq!(
            normalize_external_calendar_link("  webcal://Calendar.Example.COM:8443/us.ics#frag ")
                .ok(),
            Some((
                "https://calendar.example.com:8443/us.ics".to_string(),
                "calendar.example.com:8443".to_string()
            ))
        );
        assert_eq!(
            normalize_external_calendar_link("WebCalS://example.com/holidays.ics").ok(),
            Some((
                "https://example.com/holidays.ics".to_string(),
                "example.com".to_string()
            ))
        );
        assert_eq!(
            normalize_external_calendar_link("http://example.com/cal.ics").ok(),
            Some((
                "http://example.com/cal.ics".to_string(),
                "example.com".to_string()
            ))
        );
    }

    /// `#17279`: a calendar says why it was not read, so where private addresses are blocked
    /// for everyone, a link into the server's own network reads as one to no host at all.
    #[test]
    fn a_calendar_in_the_servers_network_reads_as_one_that_does_not_exist() {
        let kept = |setting: (&str, &str), billed: bool, address: [u8; 4]| {
            calendar_policy(&EnvSource::from_pairs([setting]), billed)
                .validate_url_and_ips("https://cal.example.com/us.ics", &[IpAddr::from(address)])
                .err()
                .map(|refusal| calendar_refusal(&refusal).to_string())
        };
        for (setting, billed) in [
            (("BILLING_ENABLED", "true"), true),
            (("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true"), false),
        ] {
            for address in [[10, 0, 3, 7], [127, 0, 0, 1]] {
                let kept = kept(setting, billed, address);
                assert_eq!(kept.as_deref(), Some("Unreachable"), "{setting:?}");
            }
            assert_eq!(kept(setting, billed, [93, 184, 216, 34]), None);
        }
        let own_network = ("BILLING_ENABLED", "false");
        assert_eq!(kept(own_network, false, [10, 0, 3, 7]), None);
        assert_eq!(
            kept(own_network, false, [127, 0, 0, 1]).as_deref(),
            Some("NotAllowed")
        );
    }

    /// And a name that only a server's own network has is refused as what it is, so nobody learns
    /// which of them exist: `localhost` does, the other does not.
    #[tokio::test]
    async fn a_name_of_the_servers_network_reads_the_same_whether_it_exists() {
        let policy = calendar_policy(&EnvSource::from_pairs([("BILLING_ENABLED", "true")]), true);
        for host in ["localhost", "no-such-name-in-this-network"] {
            let server = calendar_server(&policy, &format!("https://{host}/us.ics")).await;
            let kept = server.err().map(|error| error.to_string());
            assert_eq!(kept.as_deref(), Some("NotAllowed"), "{host}");
        }
    }

    #[tokio::test]
    async fn resolve_url_ips_handles_literal_ips_and_invalid_urls() {
        let ipv4 = resolve_url_ips("https://127.0.0.1:8443/cal.ics").await;
        assert!(ipv4.is_ok_and(|ips| ips.len() == 1));
        let ipv6 = resolve_url_ips("http://[::1]:8080/cal.ics").await;
        assert!(ipv6.is_ok_and(|ips| ips.len() == 1));
        assert!(resolve_url_ips("not a url").await.is_err());
        assert!(
            resolve_url_ips("https://nonexistent.invalid.test.local/cal.ics")
                .await
                .is_err()
        );
    }

    #[test]
    fn parse_ics_holidays_filters_timed_clamps_spans_defaults_names_and_caps_1000() {
        let Some(now) = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).single() else {
            return;
        };

        // Invalid ICS -> NotACalendar
        let bad = parse_ics_holidays_in_window("hello world", now);
        assert!(bad.is_err());
        if let Err(err) = bad {
            assert_eq!(
                parse_calendar_read_error(&err),
                (ExternalCalendarReadError::NotACalendar, None)
            );
        }

        // Mixed all-day (empty SUMMARY, very long span >366d, out-of-window) + timed meeting
        let ics = "\
BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:-//Test//EN\r\n\
BEGIN:VEVENT\r\n\
UID:allday-default\r\n\
DTSTART;VALUE=DATE:20260704\r\n\
DTEND;VALUE=DATE:20260705\r\n\
SUMMARY:   \r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:timed-meeting\r\n\
DTSTART:20260706T090000Z\r\n\
DTEND:20260706T100000Z\r\n\
SUMMARY:Standup\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:huge-span\r\n\
DTSTART;VALUE=DATE:20260620\r\n\
DTEND;VALUE=DATE:20280901\r\n\
SUMMARY:Long Holiday\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:far-past\r\n\
DTSTART;VALUE=DATE:20200101\r\n\
DTEND;VALUE=DATE:20200102\r\n\
SUMMARY:Old\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

        let holidays = parse_ics_holidays_in_window(ics, now);
        assert!(holidays.is_ok());
        if let Ok(list) = holidays {
            assert_eq!(list.len(), 2);
            assert_eq!(list[0].name.as_deref(), Some("Long Holiday"));
            assert_eq!(list[0].starts_on, "2026-06-20");
            // Clamped to 366 days inclusive (start + 365 days)
            assert_eq!(list[0].ends_on, "2027-06-20");
            assert_eq!(list[1].name.as_deref(), Some("Holiday"));
            assert_eq!(list[1].starts_on, "2026-07-04");
            assert_eq!(list[1].ends_on, "2026-07-04");
        }

        // > 1,000 all-day holidays across past & upcoming -> capped to 1,000 keeping upcoming first
        let mut big = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Test//EN\r\n");
        let base_past = NaiveDate::from_ymd_opt(2026, 4, 1);
        let base_future = NaiveDate::from_ymd_opt(2026, 6, 16);
        if let (Some(bp), Some(bf)) = (base_past, base_future) {
            for i in 0..60 {
                let d = bp + Duration::days(i);
                let next = d + Duration::days(1);
                for dup in 0..4 {
                    big.push_str(&format!(
                        "BEGIN:VEVENT\r\nUID:p-{i}-{dup}\r\nDTSTART;VALUE=DATE:{}\r\nDTEND;VALUE=DATE:{}\r\nSUMMARY:Past {i}-{dup}\r\nEND:VEVENT\r\n",
                        d.format("%Y%m%d"),
                        next.format("%Y%m%d")
                    ));
                }
            }
            for i in 0..300 {
                let d = bf + Duration::days(i);
                let next = d + Duration::days(1);
                for dup in 0..3 {
                    big.push_str(&format!(
                        "BEGIN:VEVENT\r\nUID:f-{i}-{dup}\r\nDTSTART;VALUE=DATE:{}\r\nDTEND;VALUE=DATE:{}\r\nSUMMARY:Future {i}-{dup}\r\nEND:VEVENT\r\n",
                        d.format("%Y%m%d"),
                        next.format("%Y%m%d")
                    ));
                }
            }
        }
        big.push_str("END:VCALENDAR\r\n");
        let capped = parse_ics_holidays_in_window(&big, now);
        assert!(capped.is_ok());
        if let Ok(list) = capped {
            assert_eq!(list.len(), HOLIDAYS_PER_CALENDAR);
            // All 900 upcoming entries kept + 100 most-recent past entries
            let future_count = list
                .iter()
                .filter(|h| h.name.as_deref().is_some_and(|n| n.starts_with("Future")))
                .count();
            assert_eq!(future_count, 900);
        }

        // Smoke-test default-now wrapper
        assert!(parse_ics_holidays("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nEND:VCALENDAR\r\n").is_ok());
    }
}
