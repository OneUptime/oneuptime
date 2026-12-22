use super::*;
use chrono::TimeZone;

/// The start of an hour, in UTC; the epoch, which no test expects, for an hour
/// there is not.
fn at(year: i32, month: u32, day: u32, hour: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(year, month, day, hour, 0, 0)
        .single()
        .unwrap_or_default()
}

/// What the dates are read at: 2026-12-12T10:00:00Z.
fn now() -> DateTime<Utc> {
    at(2026, 12, 12, 10)
}

/// An RFC 3339 time in milliseconds since the epoch; `i64::MIN`, which no date
/// is, for text that is none.
fn ms(rfc3339: &str) -> i64 {
    DateTime::parse_from_rfc3339(rfc3339).map_or(i64::MIN, |time| time.timestamp_millis())
}

// The expected values are what Node's RetryAfter.parseHttpDate and
// RetryAfter.parseMs (minMs 0, maxMs 5000) return at the same time.

#[test]
fn each_of_the_three_shapes_is_read() {
    for text in [
        "Sun, 06 Nov 1994 08:49:37 GMT",
        "Sunday, 06-Nov-94 08:49:37 GMT",
        "Sun Nov  6 08:49:37 1994",
        "Sun Nov 06 08:49:37 1994",
    ] {
        assert_eq!(
            parse_http_date(text, now()),
            Some(ms("1994-11-06T08:49:37Z")),
            "{text}"
        );
    }
}

#[test]
fn a_day_name_is_not_checked_against_the_date() {
    // 6 November 1994 was a Sunday: chrono refused this, Node reads it.
    assert_eq!(
        parse_http_date("Mon, 06 Nov 1994 08:49:37 GMT", now()),
        Some(ms("1994-11-06T08:49:37Z"))
    );
}

#[test]
fn a_leap_second_is_the_next_minutes_first() {
    assert_eq!(
        parse_http_date("Thu, 31 Dec 2026 23:59:60 GMT", now()),
        Some(ms("2027-01-01T00:00:00Z"))
    );
}

#[test]
fn forms_node_does_not_read_are_no_date() {
    for text in [
        // chrono's RFC 2822 reader took each of these.
        "06 Nov 1994 08:49:37 GMT",
        "Sun, 6 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nov 94 08:49:37 GMT",
        "Sun, 06 Nov 1994 08:49:37 +0000",
        "Sun, 06 Nov 1994 08:49:37 UT",
        "Sun, 06 Nov 1994 08:49:37 UTC",
        "Sun, 06 Nov 1994 08:49 GMT",
        "sun, 06 nov 1994 08:49:37 gmt",
        "Sun,  06 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nov 1994 08:49:37 GMT (comment)",
        // An RFC 850 date with a short day name, a long year or a month in capitals.
        "Sun, 06-Nov-94 08:49:37 GMT",
        "Sunday, 06-Nov-1994 08:49:37 GMT",
        "Sunday, 06-NOV-94 08:49:37 GMT",
        // asctime's day is " 6" or "06" and its year four digits.
        "Sun Nov 6 08:49:37 1994",
        "Sun  Nov  6 08:49:37 1994",
        "Sun Nov  6 08:49:37 94",
        // Digits are ASCII digits.
        "Sun, é6 Nov 1994 08:49:37 GMT",
        "Sun, 0é Nov 1994 08:49:37 GMT",
        // Days and times there are not are never the ones they roll over to.
        "Sun, 31 Nov 1994 08:49:37 GMT",
        "Sun, 00 Nov 1994 08:49:37 GMT",
        "Sun Nov  0 08:49:37 1994",
        "Sun, 06 Nov 1994 24:00:00 GMT",
        "Sun, 06 Nov 1994 08:60:00 GMT",
        "Sun, 06 Nov 1994 08:49:61 GMT",
        "",
        // Each part of each shape, as it is not written.
        "Sun, 06 Nob 1994 08:49:37 GMT",
        "Sun, 06 Nov-1994 08:49:37 GMT",
        "Sun, 06 Nov 19945 08:49:37 GMT",
        "Sun, 06 Nov 1994 x8:49:37 GMT",
        "Sun, 06 Nov 1994 08-49:37 GMT",
        "Sun, 06 Nov 1994 08:4x:37 GMT",
        "Sun, 06 Nov 1994 08:49:3x GMT",
        "Sunday 06-Nov-94 08:49:37 GMT",
        "Sunday, 6-Nov-94 08:49:37 GMT",
        "Sunday, 06 Nov 94 08:49:37 GMT",
        "Sunday, 06-Nov 94 08:49:37 GMT",
        "Sunday, 06-Nov-9x 08:49:37 GMT",
        "Sunday, 06-Nov-94 08:49 GMT",
        "Sunday, 06-Nov-94 08:49:37 UTC",
        "Sunday, 06-Nov-94 08:49:37 GMT (comment)",
        "Sun Nov-06 08:49:37 1994",
        "Sun Nov  x 08:49:37 1994",
        "Sun Nov 066 08:49:37 1994",
        "Sun Nov  6 08:49 1994",
        "Sun Nov  6 08:49:37-1994",
        "Sun Nov  6 08:49:37 1994 GMT",
    ] {
        assert_eq!(parse_http_date(text, now()), None, "{text:?}");
    }
}

#[test]
fn a_two_digit_year_is_this_centurys_unless_more_than_fifty_years_ahead() {
    for (text, expected) in [
        // chrono's %y read this as 1975 (a Thursday, so the day name agreed): a
        // date gone by, so no wait at all.
        ("Thursday, 06-Nov-75 08:49:37 GMT", "2075-11-06T08:49:37Z"),
        ("Friday, 06-Nov-26 08:49:37 GMT", "2026-11-06T08:49:37Z"),
        // Fifty years ahead to the second is still ahead; a second more is not.
        ("Sunday, 12-Dec-76 10:00:00 GMT", "2076-12-12T10:00:00Z"),
        ("Sunday, 12-Dec-76 10:00:01 GMT", "1976-12-12T10:00:01Z"),
        ("Sunday, 06-Nov-77 08:49:37 GMT", "1977-11-06T08:49:37Z"),
        ("Thursday, 29-Feb-96 08:49:37 GMT", "1996-02-29T08:49:37Z"),
        ("Tuesday, 29-Feb-00 08:49:37 GMT", "2000-02-29T08:49:37Z"),
    ] {
        assert_eq!(parse_http_date(text, now()), Some(ms(expected)), "{text}");
    }
    // 2027 has no 29 February, and the century before is not tried.
    assert_eq!(
        parse_http_date("Sunday, 29-Feb-27 08:49:37 GMT", now()),
        None
    );
}

#[test]
fn fifty_years_on_from_a_29_february_is_the_1_march() {
    let leap_day = at(2028, 2, 29, 10);
    assert_eq!(
        parse_http_date("Tuesday, 01-Mar-78 10:00:00 GMT", leap_day),
        Some(ms("2078-03-01T10:00:00Z"))
    );
    assert_eq!(
        parse_http_date("Tuesday, 01-Mar-78 10:00:01 GMT", leap_day),
        Some(ms("1978-03-01T10:00:01Z"))
    );
}

#[test]
fn retry_after_is_delay_seconds_or_a_date_held_to_five_seconds() {
    let now = now();
    for (value, expected) in [
        ("2", 2_000),
        (" \t3\t ", 3_000),
        ("0", 0),
        ("120", 5_000),
        ("9999999999999999999999999999999999999999", 5_000),
        ("Sat, 12 Dec 2026 10:00:02 GMT", 2_000),
        ("Saturday, 12-Dec-26 10:00:02 GMT", 2_000),
        ("Sun, 06 Nov 1994 08:49:37 GMT", 0),
        // 2075, not 1975: the longest wait, not none.
        ("Thursday, 06-Nov-75 08:49:37 GMT", 5_000),
    ] {
        assert_eq!(retry_after_ms(value, now), Some(expected), "{value:?}");
    }
}

#[test]
fn retry_after_that_is_neither_is_none() {
    for value in [
        "",
        " \t ",
        "1.5",
        "-5",
        "+5",
        "5 seconds",
        "1e3",
        "0x10",
        "120, 120",
        "soon",
    ] {
        assert_eq!(retry_after_ms(value, now()), None, "{value:?}");
    }
}
