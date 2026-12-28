//! A holiday calendar's link as it is kept, and the holidays its iCalendar (`.ics`) text gives,
//! worked out by [`ou_ical`] (`#14417`, `#16177`). The link itself is read as those of the
//! maintenance calendars are ([`ou_workers::external_calendars::fetch_calendar`]).

use crate::schedule_math::HolidayDates;
use chrono::{DateTime, NaiveDate, Utc};
use ou_ical::{CalendarError, Limits};
use ou_workers::external_calendars::calendar_window;
use url::Url;

/// Maximum length of an external calendar URL (`EXTERNAL_CALENDAR_MAX_LINK_LENGTH`).
const MAX_EXTERNAL_CALENDAR_LINK_LENGTH: usize = 2048;

/// Longest single holiday span in days (`HOLIDAY_MAX_LENGTH_IN_DAYS`).
pub(crate) const HOLIDAY_MAX_LENGTH_IN_DAYS: i64 = 366;

/// Maximum holidays retained per calendar (`HOLIDAYS_PER_CALENDAR`).
pub(crate) const HOLIDAYS_PER_CALENDAR: usize = 1000;

/// Default name for a holiday whose VEVENT has no SUMMARY (`HOLIDAY_DEFAULT_NAME`).
const HOLIDAY_DEFAULT_NAME: &str = "Holiday";

const NOT_A_LINK: &str = "This is not a link. Copy the calendar's iCalendar (.ics) address, starting with https:// or webcal://.";

/// Normalizes an external `.ics` calendar URL exactly like Node's
/// `normalizeExternalCalendarLink`: trims whitespace, enforces 2,048-char limit, rewrites
/// `webcal://` and `webcals://` to `https://`, requires `http://` or `https://` with a host,
/// and drops any URL fragment (`#14417` Finding 4).
pub(crate) fn normalize_external_calendar_link(
    value: &str,
) -> Result<(String, String), &'static str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("Enter the calendar's link.");
    }
    if trimmed.chars().count() > MAX_EXTERNAL_CALENDAR_LINK_LENGTH {
        return Err("The link is longer than 2,048 characters.");
    }
    let link = match trimmed.split_once("://") {
        Some((scheme, rest))
            if scheme.eq_ignore_ascii_case("webcal") || scheme.eq_ignore_ascii_case("webcals") =>
        {
            format!("https://{rest}")
        }
        _ => trimmed.to_string(),
    };
    let mut parsed = Url::parse(&link).map_err(|_| NOT_A_LINK)?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err("The link must start with https://, http:// or webcal://.");
    }
    let host = parsed
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or(NOT_A_LINK)?;
    let host = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    parsed.set_fragment(None);
    Ok((parsed.to_string(), host))
}

/// The holidays an iCalendar text gives from 90 days before `now` to a year after it
/// (`ExternalCalendarExpansion` and `HolidayCalendarUtil.fromCalendarEvents`): its all-day events,
/// each once, in order. An event at a time of day is a meeting, not a day off, and one that lasts
/// longer than a holiday can marks a span of time, such as a contract. Of more than 1,000 holidays,
/// those not over yet are kept first, then the latest of the others.
pub fn parse_ics_holidays_in_window(
    ics: &str,
    now: DateTime<Utc>,
) -> Result<Vec<HolidayDates>, CalendarError> {
    let limits = Limits {
        // The meetings of a calendar do not count against its holidays.
        max_events: usize::MAX,
        max_title_length: 100,
        ..Limits::default()
    };
    let read = ou_ical::read_events(ics, now, calendar_window(now), &limits)?;
    let mut holidays: Vec<(NaiveDate, NaiveDate, String)> = read
        .events
        .into_iter()
        .filter(|event| event.is_all_day)
        .filter_map(|event| {
            let first = event.starts_at.date_naive();
            // It ends at the midnight after its last day.
            let last = event.ends_at.date_naive().pred_opt()?;
            if (last - first).num_days() >= HOLIDAY_MAX_LENGTH_IN_DAYS {
                return None;
            }
            let name = match event.title.as_str() {
                "" => HOLIDAY_DEFAULT_NAME.to_string(),
                _ => event.title,
            };
            Some((first, last, name))
        })
        .collect();
    holidays.sort();
    holidays.dedup();

    if holidays.len() > HOLIDAYS_PER_CALENDAR {
        let today = now.date_naive();
        let (mut kept, over): (Vec<_>, Vec<_>) = holidays
            .into_iter()
            .partition(|(_, last, _)| *last >= today);
        kept.truncate(HOLIDAYS_PER_CALENDAR);
        let room = HOLIDAYS_PER_CALENDAR - kept.len();
        kept.extend(over.into_iter().rev().take(room));
        kept.sort();
        holidays = kept;
    }
    Ok(holidays
        .into_iter()
        .map(|(first, last, name)| {
            HolidayDates::new(Some(name), first.to_string(), last.to_string())
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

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

        for (written, link, host) in [
            (
                "  webcal://Calendar.Example.COM:8443/us.ics#frag ",
                "https://calendar.example.com:8443/us.ics",
                "calendar.example.com:8443",
            ),
            (
                "webcal://CAL.Example.COM/us.ics#frag",
                "https://cal.example.com/us.ics",
                "cal.example.com",
            ),
            (
                "WebCalS://example.com/holidays.ics",
                "https://example.com/holidays.ics",
                "example.com",
            ),
            (
                "http://example.com/cal.ics",
                "http://example.com/cal.ics",
                "example.com",
            ),
        ] {
            assert_eq!(
                normalize_external_calendar_link(written),
                Ok((link.to_string(), host.to_string()))
            );
        }
    }

    /// What `ics` gives on 15 June 2026.
    fn read(ics: &str) -> Result<Vec<HolidayDates>, Box<dyn std::error::Error>> {
        let now: DateTime<Utc> = "2026-06-15T12:00:00Z".parse()?;
        Ok(parse_ics_holidays_in_window(ics, now)?)
    }

    /// A meeting is none, and neither is what lasts more than 366 days.
    #[test]
    fn the_holidays_of_a_calendar_are_its_all_day_events() -> TestResult {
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
UID:366-days\r\n\
DTSTART;VALUE=DATE:20260620\r\n\
DTEND;VALUE=DATE:20270621\r\n\
SUMMARY:Long Holiday\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:367-days\r\n\
DTSTART;VALUE=DATE:20260620\r\n\
DTEND;VALUE=DATE:20270622\r\n\
SUMMARY:Contract\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:far-past\r\n\
DTSTART;VALUE=DATE:20200101\r\n\
DTEND;VALUE=DATE:20200102\r\n\
SUMMARY:Old\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";
        let holiday = |name: &str, first: &str, last: &str| {
            HolidayDates::new(Some(name.to_string()), first, last)
        };
        assert_eq!(
            read(ics)?,
            [
                holiday("Long Holiday", "2026-06-20", "2027-06-20"),
                holiday("Holiday", "2026-07-04", "2026-07-04"),
            ]
        );
        assert!(read("BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n")?.is_empty());
        Ok(())
    }

    #[test]
    fn of_more_than_a_thousand_holidays_the_ones_to_come_are_kept_first() -> TestResult {
        let mut ics = String::from("BEGIN:VCALENDAR\r\n");
        for (name, first, days, on_each) in [
            ("Past", "2026-04-01", 60, 4),
            ("Future", "2026-06-16", 300, 3),
        ] {
            let first: NaiveDate = first.parse()?;
            for day in 0..days {
                let date = (first + Duration::days(day)).format("%Y%m%d");
                for nth in 0..on_each {
                    ics.push_str(&format!(
                        "BEGIN:VEVENT\r\nUID:{name}-{day}-{nth}\r\nDTSTART;VALUE=DATE:{date}\r\nSUMMARY:{name} {day}-{nth}\r\nEND:VEVENT\r\n"
                    ));
                }
            }
        }
        ics.push_str("END:VCALENDAR\r\n");
        let kept = read(&ics)?;
        assert_eq!(kept.len(), HOLIDAYS_PER_CALENDAR);
        // All 900 to come, after the latest 100 of the others.
        let name = |holiday: &HolidayDates| holiday.name.clone().unwrap_or_default();
        assert_eq!(
            kept.iter()
                .map(name)
                .filter(|name| name.starts_with("Future"))
                .count(),
            900
        );
        assert_eq!(kept[0].starts_on, "2026-05-06");
        Ok(())
    }
}
