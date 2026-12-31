//! A calendar's events, worked out from its text, on calendars shaped as Exchange, Google
//! Calendar and OneUptime itself write them.
//!
//! Every test runs at Thursday 15 October 2026, 10:20 UTC: the window then runs from 17 July 2026
//! to 16 October 2027 (90 days back, a year ahead), as a maintenance calendar's does.

use chrono::{DateTime, TimeZone, Utc};
use ou_ical::{read_events, CalendarError, CalendarEvents, Limits, Window};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn utc(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc))
}

fn window() -> Result<Window, chrono::ParseError> {
    Ok(Window {
        starts_at: utc("2026-07-17T00:00:00Z")?,
        ends_at: utc("2027-10-16T00:00:00Z")?,
    })
}

fn read_with(text: &str, limits: &Limits) -> Result<CalendarEvents, Box<dyn std::error::Error>> {
    Ok(read_events(
        text,
        utc("2026-10-15T10:20:00Z")?,
        window()?,
        limits,
    )?)
}

fn read(text: &str) -> Result<CalendarEvents, Box<dyn std::error::Error>> {
    read_with(text, &Limits::default())
}

/// A calendar of `lines`, joined with CRLF as RFC 5545 says.
fn calendar(lines: &[String]) -> String {
    calendar_with(&[], lines)
}

fn calendar_with(header: &[&str], lines: &[String]) -> String {
    let mut all = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".to_string(),
        "PRODID:-//OneUptime Tests//EN".to_string(),
    ];
    all.extend(header.iter().map(ToString::to_string));
    all.extend_from_slice(lines);
    all.push("END:VCALENDAR".to_string());
    all.join("\r\n")
}

/// One VEVENT: `times` are its DTSTART and DTEND lines, after their names, and `extra` its other
/// lines. An empty title is none, and an empty end none.
fn event(uid: &str, title: &str, (start, end): (&str, &str), extra: &[&str]) -> Vec<String> {
    let mut lines = vec!["BEGIN:VEVENT".to_string(), format!("UID:{uid}")];
    if !title.is_empty() {
        lines.push(format!("SUMMARY:{title}"));
    }
    lines.push(format!("DTSTART{start}"));
    if !end.is_empty() {
        lines.push(format!("DTEND{end}"));
    }
    lines.extend(extra.iter().map(ToString::to_string));
    lines.push("END:VEVENT".to_string());
    lines
}

/// Each event kept: its title, when it starts and ends, and whether it is all day.
fn kept(events: &CalendarEvents) -> Vec<String> {
    events
        .events
        .iter()
        .map(|event| {
            let times = if event.is_all_day {
                format!(
                    "{} to {}",
                    event.starts_at.format("%Y-%m-%d"),
                    event.ends_at.format("%Y-%m-%d")
                )
            } else {
                format!(
                    "{} to {}",
                    event.starts_at.format("%Y-%m-%d %H:%M"),
                    event.ends_at.format("%Y-%m-%d %H:%M")
                )
            };
            format!("{}: {times}", event.title)
        })
        .collect()
}

fn titles(events: &CalendarEvents) -> Vec<&str> {
    events
        .events
        .iter()
        .map(|event| event.title.as_str())
        .collect()
}

fn starts(events: &CalendarEvents) -> Vec<String> {
    events
        .events
        .iter()
        .map(|event| event.starts_at.format("%Y-%m-%d %H:%M").to_string())
        .collect()
}

/// Central European Time as Exchange writes it: in 2026 summer time ends on 25 October.
const W_EUROPE: &[&str] = &[
    "BEGIN:VTIMEZONE",
    "TZID:W. Europe Standard Time",
    "BEGIN:STANDARD",
    "DTSTART:16010101T030000",
    "TZOFFSETFROM:+0200",
    "TZOFFSETTO:+0100",
    "RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=10",
    "END:STANDARD",
    "BEGIN:DAYLIGHT",
    "DTSTART:16010101T020000",
    "TZOFFSETFROM:+0100",
    "TZOFFSETTO:+0200",
    "RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=3",
    "END:DAYLIGHT",
    "END:VTIMEZONE",
];

#[test]
fn the_window_keeps_what_touches_it() -> TestResult {
    let events = read(&calendar(
        &[
            event(
                "too-old",
                "Too old",
                (":20260601T090000Z", ":20260601T100000Z"),
                &[],
            ),
            event(
                "across",
                "Across the start",
                (":20260716T090000Z", ":20260718T090000Z"),
                &[],
            ),
            event(
                "at-start",
                "A moment at the start",
                (":20260717T000000Z", ""),
                &[],
            ),
            event(
                "inside",
                "Inside",
                (":20261020T090000Z", ":20261020T100000Z"),
                &[],
            ),
            event(
                "too-far",
                "Too far ahead",
                (":20280101T090000Z", ":20280101T100000Z"),
                &[],
            ),
        ]
        .concat(),
    ))?;
    assert_eq!(
        titles(&events),
        ["Across the start", "A moment at the start", "Inside"]
    );
    assert_eq!(events.events_in_window, 3);
    assert!(!events.has_more_events);
    Ok(())
}

/// An Exchange change-freeze calendar: a weekly review on Mondays at 09:00 Berlin time, six times
/// from 5 October 2026, the one of 12 October cancelled (EXDATE), the one of 19 October moved to
/// Tuesday 20 October at 14:00 (RECURRENCE-ID), and a description, an attendee list and an inline
/// attachment no calendar overlay reads.
#[test]
fn an_exchange_meeting_repeats_across_the_change_from_summer_time() -> TestResult {
    let uid = "040000008200E00074C5B7101A82E008000000004A3F";
    let attachment = format!(
        "ATTACH;FMTTYPE=application/pdf;ENCODING=BASE64;VALUE=BINARY:{}",
        "QUJD".repeat(6000)
    );
    let mut lines: Vec<String> = W_EUROPE.iter().map(ToString::to_string).collect();
    lines.extend(event(
        uid,
        "Change freeze review",
        (
            ";TZID=W. Europe Standard Time:20261005T090000",
            ";TZID=W. Europe Standard Time:20261005T100000",
        ),
        &[
            "RRULE:FREQ=WEEKLY;BYDAY=MO;COUNT=6",
            "EXDATE;TZID=W. Europe Standard Time:20261012T090000",
            "DESCRIPTION:Review what may change this week.\\nBring the list.",
            "ATTENDEE;ROLE=REQ-PARTICIPANT;CN=Ops:mailto:ops@example.com",
            &attachment,
            "CLASS:PUBLIC",
            "X-MICROSOFT-CDO-BUSYSTATUS:BUSY",
        ],
    ));
    lines.extend(event(
        uid,
        "Change freeze review (moved)",
        (
            ";TZID=W. Europe Standard Time:20261020T140000",
            ";TZID=W. Europe Standard Time:20261020T150000",
        ),
        &["RECURRENCE-ID;TZID=W. Europe Standard Time:20261019T090000"],
    ));
    let events = read(&calendar(&lines))?;
    // 09:00 in Berlin: 07:00 UTC in summer time, 08:00 UTC after 25 October.
    assert_eq!(
        kept(&events),
        [
            "Change freeze review: 2026-10-05 07:00 to 2026-10-05 08:00",
            "Change freeze review (moved): 2026-10-20 12:00 to 2026-10-20 13:00",
            "Change freeze review: 2026-10-26 08:00 to 2026-10-26 09:00",
            "Change freeze review: 2026-11-02 08:00 to 2026-11-02 09:00",
            "Change freeze review: 2026-11-09 08:00 to 2026-11-09 09:00",
        ]
    );
    assert_eq!(events.skipped_series, 0);
    Ok(())
}

/// Google Calendar's public holidays: all-day dates, their last day included.
#[test]
fn all_day_events_are_dates() -> TestResult {
    let events = read(&calendar_with(
        &["CALSCALE:GREGORIAN", "X-WR-TIMEZONE:Europe/London"],
        &[
            event(
                "1",
                "Christmas Day",
                (";VALUE=DATE:20261225", ";VALUE=DATE:20261226"),
                &["TRANSP:TRANSPARENT"],
            ),
            event(
                "2",
                "Company shutdown",
                (";VALUE=DATE:20261228", ";VALUE=DATE:20270102"),
                &[],
            ),
            event("3", "One day", (";VALUE=DATE:20261101", ""), &[]),
            event(
                "4",
                "Backwards",
                (";VALUE=DATE:20261110", ";VALUE=DATE:20261108"),
                &[],
            ),
            event("5", "Three days", (":20261120", ""), &["DURATION:P3D"]),
            event(
                "6",
                "Summer change freeze",
                (";VALUE=DATE:20150801", ";VALUE=DATE:20150802"),
                &["RRULE:FREQ=YEARLY"],
            ),
        ]
        .concat(),
    ))?;
    assert_eq!(
        kept(&events),
        [
            "Summer change freeze: 2026-08-01 to 2026-08-02",
            "One day: 2026-11-01 to 2026-11-02",
            "Backwards: 2026-11-10 to 2026-11-11",
            "Three days: 2026-11-20 to 2026-11-23",
            "Christmas Day: 2026-12-25 to 2026-12-26",
            "Company shutdown: 2026-12-28 to 2027-01-02",
            "Summer change freeze: 2027-08-01 to 2027-08-02",
        ]
    );
    assert!(events.events.iter().all(|event| event.is_all_day));
    Ok(())
}

/// A TZID naming an IANA zone the file does not define is read in that zone, daylight saving
/// included; an old Mozilla one as the zone at its end.
#[test]
fn a_tzid_the_file_does_not_define_is_an_iana_zone() -> TestResult {
    let events = read(&calendar(
        &[
            event(
                "weekly",
                "Standup in New York",
                (
                    ";TZID=America/New_York:20261026T090000",
                    ";TZID=America/New_York:20261026T093000",
                ),
                &["RRULE:FREQ=WEEKLY;COUNT=2"],
            ),
            event(
                "mozilla",
                "Mozilla zone",
                (
                    ";TZID=/mozilla.org/20050126_1/Europe/Paris:20261110T090000",
                    ";TZID=/mozilla.org/20050126_1/Europe/Paris:20261110T100000",
                ),
                &[],
            ),
        ]
        .concat(),
    ))?;
    // 09:00 EDT is 13:00 UTC; after 1 November, 09:00 EST is 14:00 UTC.
    assert_eq!(
        kept(&events),
        [
            "Standup in New York: 2026-10-26 13:00 to 2026-10-26 13:30",
            "Standup in New York: 2026-11-02 14:00 to 2026-11-02 14:30",
            "Mozilla zone: 2026-11-10 08:00 to 2026-11-10 09:00",
        ]
    );
    Ok(())
}

/// British Columbia stays on UTC-7 from 1 November 2026 (IANA's 2026b), and a calendar that names
/// America/Vancouver says so.
#[test]
fn british_columbia_stays_on_daylight_time() -> TestResult {
    let events = read(&calendar(&event(
        "vancouver",
        "Patch window",
        (
            ";TZID=America/Vancouver:20261030T210000",
            ";TZID=America/Vancouver:20261030T220000",
        ),
        &["RRULE:FREQ=WEEKLY;COUNT=2"],
    )))?;
    assert_eq!(starts(&events), ["2026-10-31 04:00", "2026-11-07 04:00"]);
    Ok(())
}

/// A time with no zone is in the calendar's own (X-WR-TIMEZONE), or UTC, as is one in a zone
/// nobody knows.
#[test]
fn a_floating_time_is_in_the_calendars_zone() -> TestResult {
    let floating = [
        event(
            "summer",
            "Summer",
            (":20261014T090000", ":20261014T100000"),
            &[],
        ),
        event(
            "winter",
            "Winter",
            (":20261105T090000", ":20261105T100000"),
            &[],
        ),
        event(
            "unknown",
            "Unknown",
            (";TZID=Mars/Olympus_Mons:20261106T090000", ""),
            &[],
        ),
    ]
    .concat();
    // British Summer Time until 25 October: 09:00 BST is 08:00 UTC.
    let in_london = read(&calendar_with(&["X-WR-TIMEZONE:Europe/London"], &floating))?;
    assert_eq!(
        starts(&in_london),
        ["2026-10-14 08:00", "2026-11-05 09:00", "2026-11-06 09:00"]
    );
    assert_eq!(
        starts(&read(&calendar(&floating))?),
        ["2026-10-14 09:00", "2026-11-05 09:00", "2026-11-06 09:00"]
    );
    Ok(())
}

#[test]
fn an_event_ends_where_it_says() -> TestResult {
    let events = read(&calendar(
        &[
            event(
                "duration",
                "Two and a half hours",
                (":20261103T080000Z", ""),
                &["DURATION:PT2H30M"],
            ),
            event("moment", "A moment", (":20261104T080000Z", ""), &[]),
            event(
                "backwards",
                "Ends before it starts",
                (":20261105T080000Z", ":20261105T070000Z"),
                &[],
            ),
        ]
        .concat(),
    ))?;
    assert_eq!(
        kept(&events),
        [
            "Two and a half hours: 2026-11-03 08:00 to 2026-11-03 10:30",
            "A moment: 2026-11-04 08:00 to 2026-11-04 08:00",
            "Ends before it starts: 2026-11-05 08:00 to 2026-11-05 08:00",
        ]
    );
    Ok(())
}

/// A private or confidential event keeps its time but not its title.
#[test]
fn a_private_event_has_no_title() -> TestResult {
    let events = read(&calendar(
        &[
            event(
                "1",
                "Interview with Ana",
                (":20261103T080000Z", ""),
                &["CLASS:PRIVATE"],
            ),
            event(
                "2",
                "Acquisition talks",
                (":20261104T080000Z", ""),
                &["CLASS:confidential"],
            ),
            event("3", "", (":20261105T080000Z", ""), &[]),
            event(
                "4",
                "Line one\\nLine two\\n\\n   Line three",
                (":20261106T080000Z", ""),
                &[],
            ),
            event("5", &"x".repeat(2000), (":20261107T080000Z", ""), &[]),
        ]
        .concat(),
    ))?;
    let long = "x".repeat(500);
    assert_eq!(
        titles(&events),
        ["", "", "", "Line one Line two Line three", &long]
    );
    Ok(())
}

/// A cancelled event, and a cancelled time of a repeating one, are left out.
#[test]
fn what_is_called_off_is_left_out() -> TestResult {
    let events = read(&calendar(
        &[
            event(
                "cancelled",
                "Called off",
                (":20261103T080000Z", ":20261103T090000Z"),
                &["STATUS:CANCELLED"],
            ),
            event(
                "daily",
                "Daily window",
                (":20261110T020000Z", ":20261110T030000Z"),
                &["RRULE:FREQ=DAILY;COUNT=3"],
            ),
            event(
                "daily",
                "Daily window",
                (":20261111T020000Z", ":20261111T030000Z"),
                &["RECURRENCE-ID:20261111T020000Z", "STATUS:CANCELLED"],
            ),
        ]
        .concat(),
    ))?;
    assert_eq!(starts(&events), ["2026-11-10 02:00", "2026-11-12 02:00"]);
    Ok(())
}

#[test]
fn rdates_are_added_and_exdates_taken_away() -> TestResult {
    let events = read(&calendar(&event(
        "patching",
        "Patching",
        (":20261101T220000Z", ":20261101T230000Z"),
        &[
            "RRULE:FREQ=MONTHLY;COUNT=3",
            "RDATE:20261115T220000Z,20261116T220000Z",
            "EXDATE:20261201T220000Z",
        ],
    )))?;
    assert_eq!(
        starts(&events),
        [
            "2026-11-01 22:00",
            "2026-11-15 22:00",
            "2026-11-16 22:00",
            "2027-01-01 22:00"
        ]
    );
    Ok(())
}

/// Overrides: one in UTC of a time in a zone, one whose event is not in the file, one moved from
/// past the window into it, and one that moves every later time too (RANGE=THISANDFUTURE).
#[test]
fn overrides_replace_the_times_they_name() -> TestResult {
    let events = read(&calendar(
        &[
            event(
                "weekly",
                "Weekly",
                (
                    ";TZID=Europe/Berlin:20261102T090000",
                    ";TZID=Europe/Berlin:20261102T100000",
                ),
                &["RRULE:FREQ=WEEKLY;COUNT=2"],
            ),
            event(
                "weekly",
                "Weekly, an hour later",
                (
                    ";TZID=Europe/Berlin:20261109T100000",
                    ";TZID=Europe/Berlin:20261109T110000",
                ),
                &["RECURRENCE-ID;TZID=Europe/Berlin:20261109T090000"],
            ),
            event(
                "orphan",
                "Moved, from a series we do not have",
                (":20261103T080000Z", ":20261103T090000Z"),
                &["RECURRENCE-ID:20261102T080000Z"],
            ),
            event(
                "yearly",
                "Yearly review",
                (":20260101T090000Z", ":20260101T100000Z"),
                &["RRULE:FREQ=YEARLY;COUNT=4"],
            ),
            // The 2028 review, brought forward into December 2026.
            event(
                "yearly",
                "Yearly review (brought forward)",
                (":20261201T090000Z", ":20261201T100000Z"),
                &["RECURRENCE-ID:20280101T090000Z"],
            ),
        ]
        .concat(),
    ))?;
    assert_eq!(
        kept(&events),
        [
            "Weekly: 2026-11-02 08:00 to 2026-11-02 09:00",
            "Moved, from a series we do not have: 2026-11-03 08:00 to 2026-11-03 09:00",
            "Weekly, an hour later: 2026-11-09 09:00 to 2026-11-09 10:00",
            "Yearly review (brought forward): 2026-12-01 09:00 to 2026-12-01 10:00",
            "Yearly review: 2027-01-01 09:00 to 2027-01-01 10:00",
        ]
    );

    let events = read(&calendar(
        &[
            event(
                "daily",
                "Daily",
                (":20261102T090000Z", ":20261102T100000Z"),
                &["RRULE:FREQ=DAILY;COUNT=4"],
            ),
            event(
                "daily",
                "Daily, from now on later and longer",
                (":20261104T103000Z", ":20261104T123000Z"),
                &["RECURRENCE-ID;RANGE=THISANDFUTURE:20261104T090000Z"],
            ),
        ]
        .concat(),
    ))?;
    assert_eq!(
        kept(&events),
        [
            "Daily: 2026-11-02 09:00 to 2026-11-02 10:00",
            "Daily: 2026-11-03 09:00 to 2026-11-03 10:00",
            "Daily, from now on later and longer: 2026-11-04 10:30 to 2026-11-04 12:30",
            "Daily, from now on later and longer: 2026-11-05 10:30 to 2026-11-05 12:30",
        ]
    );
    Ok(())
}

/// The same event twice at the same time is kept once; two events with one UID both are.
#[test]
fn one_event_is_kept_once() -> TestResult {
    let twice = event(
        "twice",
        "Written twice",
        (":20261103T080000Z", ":20261103T090000Z"),
        &[],
    );
    let other = event(
        "twice",
        "Another",
        (":20261104T080000Z", ":20261104T090000Z"),
        &[],
    );
    let events = read(&calendar(&[twice.clone(), twice, other].concat()))?;
    assert_eq!(titles(&events), ["Written twice", "Another"]);
    Ok(())
}

#[test]
fn every_calendar_of_a_text_is_read() -> TestResult {
    let first = calendar(&event(
        "1",
        "From the first",
        (":20261103T080000Z", ""),
        &[],
    ));
    let second = calendar(&event(
        "2",
        "From the second",
        (":20261104T080000Z", ""),
        &[],
    ));
    let events = read(&format!("{first}\r\n{second}"))?;
    assert_eq!(titles(&events), ["From the first", "From the second"]);
    Ok(())
}

/// The events nearest now are kept when a calendar holds more than it keeps: one in progress is
/// the nearest of all.
#[test]
fn the_events_nearest_now_are_kept() -> TestResult {
    let mut lines: Vec<String> = (1..=12)
        .flat_map(|day| {
            let start = format!(":202611{day:02}T080000Z");
            event(
                &format!("day-{day}"),
                &format!("Day {day}"),
                (&start, ""),
                &[],
            )
        })
        .collect();
    lines.extend(event(
        "now",
        "Happening now",
        (":20261015T100000Z", ":20261015T110000Z"),
        &[],
    ));
    lines.extend(event(
        "past",
        "Long past",
        (":20260801T100000Z", ":20260801T110000Z"),
        &[],
    ));
    let limits = Limits {
        max_events: 4,
        ..Limits::default()
    };
    let events = read_with(&calendar(&lines), &limits)?;
    assert_eq!(
        titles(&events),
        ["Happening now", "Day 1", "Day 2", "Day 3"]
    );
    assert_eq!(events.events_in_window, 14);
    assert!(events.has_more_events);
    Ok(())
}

/// What cannot be read, or steps too often or too long, is left out, and the rest is read.
#[test]
fn an_event_that_cannot_be_read_leaves_the_rest() -> TestResult {
    let normal = event(
        "normal",
        "A normal event",
        (":20261103T080000Z", ":20261103T090000Z"),
        &[],
    );
    for rule in [
        "RRULE:FREQ=MINUTELY",
        "RRULE:FREQ=SECONDLY",
        "RRULE:FREQ=WEEKLY;BYMONTHDAY=3",
        "RRULE:FREQ=NEVER",
        "EXDATE:20261103T08",
    ] {
        let odd = event(
            "odd",
            "Odd",
            (":20261015T090000Z", ""),
            &["RRULE:FREQ=DAILY", rule],
        );
        let events = read(&calendar(&[odd, normal.clone()].concat()))?;
        assert_eq!(titles(&events), ["A normal event"], "{rule}");
        assert_eq!(events.skipped_series, 1, "{rule}");
        assert!(!events.has_more_events, "{rule}");
    }
    // An all-day event cannot happen every hour.
    let hourly = event(
        "odd",
        "Odd",
        (";VALUE=DATE:20261015", ""),
        &["RRULE:FREQ=HOURLY"],
    );
    let events = read(&calendar(&[hourly, normal.clone()].concat()))?;
    assert_eq!(titles(&events), ["A normal event"]);
    assert_eq!(events.skipped_series, 1);
    for start in [":soon", ":20261103T08", ":20261332"] {
        let odd = event("odd", "Odd", (start, ""), &[]);
        let events = read(&calendar(&[odd, normal.clone()].concat()))?;
        assert_eq!(titles(&events), ["A normal event"], "{start}");
        assert_eq!(events.skipped_series, 1, "{start}");
    }
    // One that does not say when it is is drawn nowhere, and is no failure.
    let timeless = ["BEGIN:VEVENT", "UID:x", "SUMMARY:Some day", "END:VEVENT"];
    let timeless: Vec<String> = timeless.iter().map(ToString::to_string).collect();
    let events = read(&calendar(&[timeless, normal].concat()))?;
    assert_eq!(titles(&events), ["A normal event"]);
    assert_eq!(events.skipped_series, 0);
    Ok(())
}

#[test]
fn a_calendar_takes_a_bounded_number_of_steps() -> TestResult {
    let normal = event(
        "normal",
        "A normal event",
        (":20261103T080000Z", ":20261103T090000Z"),
        &[],
    );
    // Daily since 2000: about 9,800 times before the window.
    let since_2000 = event(
        "old",
        "Daily since 2000",
        (":20000101T090000Z", ""),
        &["RRULE:FREQ=DAILY"],
    );
    let text = calendar(&[since_2000, normal].concat());
    let limits = Limits {
        max_steps_per_event: 1_000,
        ..Limits::default()
    };
    let events = read_with(&text, &limits)?;
    assert_eq!(titles(&events), ["A normal event"]);
    assert_eq!(events.skipped_series, 1);
    assert!(!events.has_more_events);
    // With the steps any calendar may take, every day of the window is there.
    assert_eq!(read(&text)?.events.len(), 457);

    // The whole calendar's steps run out: it says there may be more.
    let daily = event(
        "daily",
        "Daily",
        (":20261001T090000Z", ""),
        &["RRULE:FREQ=DAILY"],
    );
    let limits = Limits {
        max_steps: 50,
        ..Limits::default()
    };
    let events = read_with(&calendar(&daily), &limits)?;
    assert_eq!(events.events.len(), 50);
    assert!(events.has_more_events);

    // So do the occurrences.
    let limits = Limits {
        max_occurrences: 7,
        ..Limits::default()
    };
    let events = read_with(&calendar(&daily), &limits)?;
    assert_eq!(events.events.len(), 7);
    assert!(events.has_more_events);
    Ok(())
}

/// February has no 30th: the rule gives nothing after its first time, and ends. Hourly ones
/// written to look for it from year 1 on end the reading.
#[test]
fn a_rule_that_never_matches_ends() -> TestResult {
    let never = "RRULE:FREQ=DAILY;BYMONTH=2;BYMONTHDAY=30";
    let text = calendar(&event(
        "never",
        "Never",
        (":20260101T090000Z", ""),
        &[never],
    ));
    assert_eq!(read(&text)?, CalendarEvents::default());
    let text = calendar(&event("once", "Once", (":20261101T090000Z", ""), &[never]));
    assert_eq!(starts(&read(&text)?), ["2026-11-01 09:00"]);

    let never = "RRULE:FREQ=HOURLY;BYMONTH=2;BYMONTHDAY=30";
    let text = calendar(&event(
        "never",
        "Never",
        (":00010101T090000Z", ""),
        &[never],
    ));
    let said = read(&text).err().map(|error| error.to_string());
    assert_eq!(said, Some(CalendarError::TooComplex.to_string()));
    Ok(())
}

#[test]
fn what_is_not_a_calendar_is_said() {
    for text in [
        "",
        "\r\n\r\n   \r\n",
        "<!doctype html><html><body>Sign in</body></html>",
        "{\"events\": []}",
        "BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Ana\r\nEND:VCARD",
        // Cut off half way.
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:x\r\nDTSTART:20261103T080000Z",
    ] {
        let now = Utc
            .timestamp_opt(1_792_059_600, 0)
            .single()
            .unwrap_or_default();
        let window = Window {
            starts_at: now,
            ends_at: now,
        };
        let said = read_events(text, now, window, &Limits::default());
        assert_eq!(said, Err(CalendarError::NotACalendar), "{text:?}");
    }
}

/// The largest calendar a link may answer, of the smallest events there are, is read in moments.
#[test]
fn a_calendar_of_5_mib_is_read() -> TestResult {
    let mut lines = Vec::new();
    let mut length = 0;
    let first = utc("2026-10-16T09:00:00Z")?;
    for index in 0_i64.. {
        let start =
            first + chrono::Duration::days(index % 300) + chrono::Duration::minutes(index % 60);
        let start = start.format(":%Y%m%dT%H%M%SZ").to_string();
        let smallest = event(&index.to_string(), "", (&start, ""), &[]);
        length += smallest.iter().map(|line| line.len() + 2).sum::<usize>();
        if length > 5 * 1024 * 1024 - 200 {
            break;
        }
        lines.extend(smallest);
    }
    let events = read(&calendar(&lines))?;
    assert_eq!(events.events.len(), 2_000);
    // The occurrences worked out are capped, and the calendar says there are more.
    assert!(events.has_more_events);
    Ok(())
}

#[test]
fn extreme_duration_in_repeating_event_never_overflows() -> TestResult {
    // Huge DURATION on a repeating event must not overflow i64 arithmetic when checking window overlap.
    let cal = calendar(&event(
        "huge-dur",
        "Extreme duration",
        (":20261015T090000Z", ""),
        &["DURATION:P999999999D", "RRULE:FREQ=DAILY;COUNT=2"],
    ));
    let result = read(&cal);
    // Whether the unreadable end timestamp skips the series or keeps valid rows, it must never panic.
    assert!(result.is_ok(), "unexpected error: {result:?}");

    // Also verify VTIMEZONE vs IANA TZID produce identical UTC start instants during America/New_York fall-back.
    let ny_vtz = [
        "BEGIN:VTIMEZONE",
        "TZID:Custom Eastern",
        "BEGIN:DAYLIGHT",
        "DTSTART:20070311T020000",
        "TZOFFSETFROM:-0500",
        "TZOFFSETTO:-0400",
        "RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU",
        "END:DAYLIGHT",
        "BEGIN:STANDARD",
        "DTSTART:20071104T020000",
        "TZOFFSETFROM:-0400",
        "TZOFFSETTO:-0500",
        "RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU",
        "END:STANDARD",
        "END:VTIMEZONE",
    ];
    let mut vtz_lines: Vec<String> = ny_vtz.iter().map(ToString::to_string).collect();
    vtz_lines.extend(event(
        "dst-vtz",
        "Fallback",
        (
            ";TZID=Custom Eastern:20261101T013000",
            ";TZID=Custom Eastern:20261101T023000",
        ),
        &[],
    ));
    let iana_lines = event(
        "dst-iana",
        "Fallback",
        (
            ";TZID=America/New_York:20261101T013000",
            ";TZID=America/New_York:20261101T023000",
        ),
        &[],
    );
    let from_vtz = read(&calendar(&vtz_lines))?;
    let from_iana = read(&calendar(&iana_lines))?;
    assert_eq!(from_vtz.events.len(), 1);
    assert_eq!(from_iana.events.len(), 1);
    assert_eq!(from_vtz.events[0].starts_at, from_iana.events[0].starts_at);
    assert_eq!(from_vtz.events[0].ends_at, from_iana.events[0].ends_at);
    assert_eq!(
        from_vtz.events[0]
            .starts_at
            .format("%Y-%m-%d %H:%M")
            .to_string(),
        "2026-11-01 05:30"
    );
    Ok(())
}

#[test]
fn unreadable_duration_falls_back_to_default_span_without_dropping_event() -> TestResult {
    let mut lines = event(
        "huge-all-day",
        "Overflow Holiday",
        (";VALUE=DATE:20261016", ""),
        &["DURATION:P9223372036854775807D"],
    );
    lines.extend(event(
        "huge-timed",
        "Overflow Meeting",
        (":20261016T090000Z", ""),
        &["DURATION:PT9223372036854775807S"],
    ));
    let events = read(&calendar(&lines))?;
    assert_eq!(events.events.len(), 2);
    assert_eq!(events.events[0].title, "Overflow Holiday");
    assert!(events.events[0].is_all_day);
    assert_eq!(
        events.events[0].ends_at - events.events[0].starts_at,
        chrono::Duration::days(1)
    );
    assert_eq!(events.events[1].title, "Overflow Meeting");
    assert!(!events.events[1].is_all_day);
    assert_eq!(events.events[1].ends_at, events.events[1].starts_at);
    Ok(())
}

#[test]
fn recurrence_error_display_override_and_vtimezone_edge_cases() -> TestResult {
    assert_eq!(
        CalendarError::NotACalendar.to_string(),
        "the text is not an iCalendar file"
    );
    assert_eq!(
        CalendarError::TooComplex.to_string(),
        "the calendar takes too long to work out"
    );

    // Repeating events with unreadable DURATION fall back to 1 day (all-day) or 0s (timed).
    let mut lines = event(
        "rep-all-day",
        "Bad Dur Day",
        (";VALUE=DATE:20261016", ""),
        &["DURATION:NOTADUR", "RRULE:FREQ=DAILY;COUNT=2"],
    );
    lines.extend(event(
        "rep-timed",
        "Bad Dur Timed",
        (":20261016T090000Z", ""),
        &["DURATION:NOTADUR", "RRULE:FREQ=DAILY;COUNT=2"],
    ));
    let events = read(&calendar(&lines))?;
    assert_eq!(events.events.len(), 4);

    // Override with unreadable RECURRENCE-ID is ignored while valid master series stays.
    let mut override_lines = event(
        "ov-1",
        "Master",
        (":20261016T090000Z", ":20261016T100000Z"),
        &["RRULE:FREQ=DAILY;COUNT=2"],
    );
    override_lines.extend(event(
        "ov-1",
        "Bad Override",
        (":20261017T110000Z", ":20261017T120000Z"),
        &["RECURRENCE-ID:not-a-date"],
    ));
    let events = read(&calendar(&override_lines))?;
    assert_eq!(events.events.len(), 2);

    // Brought-in override past window stops cleanly when max_occurrences is reached.
    let mut brought_lines = event(
        "br-1",
        "Master",
        (":20261016T090000Z", ":20261016T100000Z"),
        &["RRULE:FREQ=DAILY"],
    );
    brought_lines.extend(event(
        "br-1",
        "Moved Early 1",
        (":20261017T080000Z", ":20261017T090000Z"),
        &["RECURRENCE-ID:20280105T090000Z"],
    ));
    brought_lines.extend(event(
        "br-1",
        "Moved Early 2",
        (":20261017T100000Z", ":20261017T110000Z"),
        &["RECURRENCE-ID:20280106T090000Z"],
    ));
    let limits = Limits {
        max_occurrences: 1,
        ..Limits::default()
    };
    let events = read_with(&calendar(&brought_lines), &limits)?;
    assert_eq!(events.events.len(), 1);
    assert!(events.has_more_events);

    // Yearly BYYEARDAY+BYDAY, Yearly BYDAY+BYMONTHDAY, BYSECOND, Monthly/Weekly/Hourly hitting horizon.
    let mut rule_lines = event(
        "yd-bd",
        "YearDay Mon",
        (":20260101T090000Z", ":20260101T100000Z"),
        &["RRULE:FREQ=YEARLY;BYYEARDAY=1,2,3,4,5,6,7;BYDAY=MO"],
    );
    rule_lines.extend(event(
        "bd-md",
        "Friday 13",
        (":20260101T090000Z", ":20260101T100000Z"),
        &["RRULE:FREQ=YEARLY;BYDAY=FR;BYMONTHDAY=13;BYSECOND=30"],
    ));
    rule_lines.extend(event(
        "m-hor",
        "Monthly Horizon",
        (":20261101T090000Z", ":20261101T100000Z"),
        &["RRULE:FREQ=MONTHLY;BYMONTH=2;BYMONTHDAY=30"],
    ));
    rule_lines.extend(event(
        "w-hor",
        "Weekly Horizon",
        (":20261101T090000Z", ":20261101T100000Z"),
        &["RRULE:FREQ=WEEKLY;BYMONTH=2;BYDAY=MO;INTERVAL=4"],
    ));
    rule_lines.extend(event(
        "h-hor",
        "Hourly Horizon",
        (":20271101T090000Z", ":20271101T100000Z"),
        &["RRULE:FREQ=HOURLY;BYMONTH=2;INTERVAL=24"],
    ));
    let events = read(&calendar(&rule_lines))?;
    assert!(!events.events.is_empty());

    // VTIMEZONE observance with floating RDATE (no Z suffix).
    let mut vtz_rdate = vec![
        "BEGIN:VTIMEZONE".to_string(),
        "TZID:FloatingRdateZone".to_string(),
        "BEGIN:STANDARD".to_string(),
        "DTSTART:20260101T020000".to_string(),
        "TZOFFSETFROM:+0200".to_string(),
        "TZOFFSETTO:+0100".to_string(),
        "RDATE:20261025T030000".to_string(),
        "END:STANDARD".to_string(),
        "END:VTIMEZONE".to_string(),
    ];
    vtz_rdate.extend(event(
        "rdate-ev",
        "Rdate Event",
        (
            ";TZID=FloatingRdateZone:20261103T090000",
            ";TZID=FloatingRdateZone:20261103T100000",
        ),
        &[],
    ));
    let events = read(&calendar(&vtz_rdate))?;
    assert_eq!(events.events.len(), 1);

    // Non-digit time field in DTSTART is rejected cleanly without crashing, and over-long folded line is dropped.
    let mut bad_lines = event("bad-time", "Bad Time", (":20261103T09xx00Z", ""), &[]);
    let long_chunk = "x".repeat(40_000);
    bad_lines.push("BEGIN:VEVENT".to_string());
    bad_lines.push("UID:long-fold".to_string());
    bad_lines.push("DTSTART:20261103T090000Z".to_string());
    bad_lines.push("DTEND:20261103T100000Z".to_string());
    bad_lines.push(format!("DESCRIPTION:{long_chunk}"));
    bad_lines.push(format!(" {long_chunk}"));
    bad_lines.push(format!(" {long_chunk}"));
    bad_lines.push("SUMMARY:After Long Fold".to_string());
    bad_lines.push("END:VEVENT".to_string());
    let events = read(&calendar(&bad_lines))?;
    assert_eq!(titles(&events), ["After Long Fold"]);
    assert_eq!(events.skipped_series, 1);

    // R4-SANDBOX-001: reject excessive root VCALENDAR components.
    let mut many_cals = String::new();
    for idx in 0..101 {
        many_cals.push_str(&format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:cal-{idx}\r\nDTSTART:20261103T090000Z\r\nDTEND:20261103T100000Z\r\nSUMMARY:E{idx}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        ));
    }
    assert_eq!(
        read_events(
            &many_cals,
            utc("2026-10-15T10:20:00Z")?,
            window()?,
            &Limits::default(),
        ),
        Err(CalendarError::TooComplex)
    );

    // R4-SANDBOX-002: pathological hourly + BYSETPOS + BYMONTHDAY + BYDAY terminates promptly.
    let hourly_complex = calendar(&event(
        "hourly-complex",
        "Hourly Complex",
        (":19700101T000000Z", ":19700101T010000Z"),
        &["RRULE:FREQ=HOURLY;BYMONTH=2;BYMONTHDAY=30;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=1,-1"],
    ));
    let started = std::time::Instant::now();
    let res = read_events(
        &hourly_complex,
        utc("2026-10-15T10:20:00Z")?,
        window()?,
        &Limits::default(),
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "hourly complex rule took too long: {:?}",
        started.elapsed()
    );
    assert!(
        res.is_ok() || matches!(res, Err(CalendarError::TooComplex)),
        "unexpected result: {res:?}"
    );

    // R5-SANDBOX-001: deeply nested unrecognized TZID with thousands of '/' segments
    // must be rejected in O(1) without O(N^2) IANA suffix scanning.
    let deep_tzid = vec!["x"; 8_000].join("/");
    let deep_tz_cal = calendar(&event(
        "deep-tz",
        "Deep TZ",
        (
            &format!(";TZID={deep_tzid}:20261103T090000"),
            &format!(";TZID={deep_tzid}:20261103T100000"),
        ),
        &[],
    ));
    let tz_started = std::time::Instant::now();
    let tz_res = read_events(
        &deep_tz_cal,
        utc("2026-10-15T10:20:00Z")?,
        window()?,
        &Limits::default(),
    );
    assert!(
        tz_started.elapsed() < std::time::Duration::from_secs(2),
        "deep TZID lookup took too long: {:?}",
        tz_started.elapsed()
    );
    assert!(tz_res.is_ok(), "unexpected error: {tz_res:?}");

    // R5-SANDBOX-003: pathological yearly rule with BYDAY/BYMONTHDAY=31/BYSETPOS=366
    // must terminate promptly under step budgets.
    let yearly_complex = calendar(&event(
        "yearly-complex",
        "Yearly Complex",
        (":00010101T090000Z", ":00010101T100000Z"),
        &["RRULE:FREQ=YEARLY;BYMONTHDAY=31;BYDAY=MO,TU,WE,TH,FR,SA,SU;BYSETPOS=366"],
    ));
    let yearly_started = std::time::Instant::now();
    let yearly_res = read_events(
        &yearly_complex,
        utc("2026-10-15T10:20:00Z")?,
        window()?,
        &Limits::default(),
    );
    assert!(
        yearly_started.elapsed() < std::time::Duration::from_secs(2),
        "yearly complex rule took too long: {:?}",
        yearly_started.elapsed()
    );
    assert!(
        yearly_res.is_ok() || matches!(yearly_res, Err(CalendarError::TooComplex)),
        "unexpected result: {yearly_res:?}"
    );

    // R5-SANDBOX-004: heavily folded multibyte property line stays linear and drops cleanly.
    let mut folded = String::from(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:folded-mb\r\nDTSTART:20261103T090000Z\r\nDTEND:20261103T100000Z\r\nDESCRIPTION:",
    );
    for _ in 0..5_000 {
        folded.push_str("\r\n 😀😀");
    }
    folded.push_str("\r\nSUMMARY:Folded OK\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n");
    let fold_started = std::time::Instant::now();
    let folded_res = read(&folded)?;
    assert!(
        fold_started.elapsed() < std::time::Duration::from_secs(2),
        "folded multibyte line took too long: {:?}",
        fold_started.elapsed()
    );
    assert_eq!(titles(&folded_res), ["Folded OK"]);
    Ok(())
}
