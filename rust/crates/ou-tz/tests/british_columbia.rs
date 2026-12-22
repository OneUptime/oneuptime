//! BRITISH COLUMBIA IS UTC-7 ALL YEAR (issues #9999, #14528).
//!
//! British Columbia moved to permanent UTC-7 in March 2026. IANA's tz database release 2026b
//! models it as America/Vancouver (and its old name Canada/Pacific) not falling back on
//! 2026-11-01: from 02:00 that night its clocks stay at UTC-7, named MST. The server worked
//! out times with chrono-tz's 2025b, so from 1 November every time it worked out there was an
//! hour off. These pin the change in the server's zones, as
//! `packages/Common/Tests/Types/TimezoneBritishColumbia.test.ts` pins it in moment-timezone's;
//! Los Angeles and Tijuana, which keep daylight saving time, still fall back. The on-call
//! handoffs and status page days worked out with them are pinned where they are worked out
//! (ou-domain-incidents' schedule_math, ou-domain-platform's status_page_uptime).
//!
//! The releases after 2026b changed more zones' future than British Columbia's; one of each
//! is pinned at the end.

use chrono::{DateTime, Days, Duration, LocalResult, NaiveDateTime, Offset, TimeZone, Utc};
use ou_tz::Tz;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type AnyError = Box<dyn std::error::Error>;

const VANCOUVER: &str = "America/Vancouver";
const CANADA_PACIFIC: &str = "Canada/Pacific";
const LOS_ANGELES: &str = "America/Los_Angeles";
const TIJUANA: &str = "America/Tijuana";

const HOUR: i32 = 3600;

fn zone(name: &str) -> Result<Tz, AnyError> {
    Ok(name.parse()?)
}

fn at(text: &str) -> Result<DateTime<Utc>, AnyError> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

/// 02:00 local on 2026-11-01: when the Pacific zones that keep DST fall back.
fn fall_back() -> Result<DateTime<Utc>, AnyError> {
    at("2026-11-01T09:00:00Z")
}

/// `name`'s offset from UTC at `instant`, in seconds.
fn offset(name: &str, instant: DateTime<Utc>) -> Result<i32, AnyError> {
    Ok(instant
        .with_timezone(&zone(name)?)
        .offset()
        .fix()
        .local_minus_utc())
}

/// `name`'s abbreviation at `instant`, as `%Z` writes it.
fn abbreviation(name: &str, instant: DateTime<Utc>) -> Result<String, AnyError> {
    Ok(instant.with_timezone(&zone(name)?).format("%Z").to_string())
}

/// Every instant from `start` to `end`, `step` apart.
fn every(start: DateTime<Utc>, end: DateTime<Utc>, step: Duration) -> Vec<DateTime<Utc>> {
    std::iter::successors(Some(start), |instant| Some(*instant + step))
        .take_while(|instant| *instant <= end)
        .collect()
}

#[test]
fn british_columbia_is_utc_minus_7_on_2026_12_01_and_on_2027_01_15() -> TestResult {
    for name in [VANCOUVER, CANADA_PACIFIC] {
        assert_eq!(
            offset(name, at("2026-12-01T12:00:00Z")?)?,
            -7 * HOUR,
            "{name}"
        );
        assert_eq!(
            offset(name, at("2027-01-15T12:00:00Z")?)?,
            -7 * HOUR,
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn british_columbia_is_utc_minus_7_every_minute_of_the_night_it_no_longer_falls_back() -> TestResult
{
    let night = every(
        at("2026-11-01T06:00:00Z")?,
        at("2026-11-01T12:00:00Z")?,
        Duration::minutes(1),
    );
    assert_eq!(night.len(), 361);
    for name in [VANCOUVER, CANADA_PACIFIC] {
        for instant in &night {
            assert_eq!(offset(name, *instant)?, -7 * HOUR, "{name} at {instant}");
        }
    }
    Ok(())
}

#[test]
fn british_columbia_is_utc_minus_7_every_hour_from_october_2026_to_the_end_of_2027() -> TestResult {
    let hours = every(
        at("2026-10-01T00:00:00Z")?,
        at("2027-12-31T23:00:00Z")?,
        Duration::hours(1),
    );
    for name in [VANCOUVER, CANADA_PACIFIC] {
        for instant in &hours {
            assert_eq!(offset(name, *instant)?, -7 * HOUR, "{name} at {instant}");
        }
    }
    Ok(())
}

#[test]
fn its_clocks_read_02_00_when_the_pacific_zones_that_keep_dst_read_01_00_again() -> TestResult {
    let wall = |name: &str| -> Result<String, AnyError> {
        Ok(fall_back()?
            .with_timezone(&zone(name)?)
            .format("%Y-%m-%d %H:%M")
            .to_string())
    };
    assert_eq!(wall(VANCOUVER)?, "2026-11-01 02:00");
    assert_eq!(wall(LOS_ANGELES)?, "2026-11-01 01:00");
    Ok(())
}

#[test]
fn half_past_one_on_2026_11_01_happens_once_in_vancouver_twice_in_los_angeles() -> TestResult {
    let half_past_one = NaiveDateTime::parse_from_str("2026-11-01 01:30", "%Y-%m-%d %H:%M")?;

    let vancouver = zone(VANCOUVER)?.from_local_datetime(&half_past_one);
    let once = vancouver
        .single()
        .ok_or("01:30 happens once in Vancouver")?;
    assert_eq!(once.with_timezone(&Utc), at("2026-11-01T08:30:00Z")?);

    let LocalResult::Ambiguous(pdt, pst) = zone(LOS_ANGELES)?.from_local_datetime(&half_past_one)
    else {
        return Err("01:30 happens twice in Los Angeles".into());
    };
    assert_eq!(pdt.with_timezone(&Utc), at("2026-11-01T08:30:00Z")?);
    assert_eq!(pst.with_timezone(&Utc), at("2026-11-01T09:30:00Z")?);
    Ok(())
}

#[test]
fn the_abbreviation_is_pdt_until_02_00_on_2026_11_01_and_mst_from_then_on() -> TestResult {
    let just_before = fall_back()? - Duration::seconds(1);
    for name in [VANCOUVER, CANADA_PACIFIC] {
        assert_eq!(
            abbreviation(name, at("2026-10-15T12:00:00Z")?)?,
            "PDT",
            "{name}"
        );
        assert_eq!(abbreviation(name, just_before)?, "PDT", "{name}");
        assert_eq!(abbreviation(name, fall_back()?)?, "MST", "{name}");
        assert_eq!(
            abbreviation(name, at("2026-12-01T12:00:00Z")?)?,
            "MST",
            "{name}"
        );
        assert_eq!(
            abbreviation(name, at("2027-07-01T12:00:00Z")?)?,
            "MST",
            "{name}"
        );
    }
    for name in [LOS_ANGELES, TIJUANA] {
        assert_eq!(
            abbreviation(name, at("2026-12-01T12:00:00Z")?)?,
            "PST",
            "{name}"
        );
        assert_eq!(
            abbreviation(name, at("2027-07-01T12:00:00Z")?)?,
            "PDT",
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn los_angeles_and_tijuana_still_fall_back_at_02_00_on_2026_11_01_and_spring_forward_on_2027_03_14(
) -> TestResult {
    for name in [LOS_ANGELES, TIJUANA] {
        assert_eq!(
            offset(name, at("2026-10-15T12:00:00Z")?)?,
            -7 * HOUR,
            "{name}"
        );
        assert_eq!(
            offset(name, fall_back()? - Duration::seconds(1))?,
            -7 * HOUR,
            "{name}"
        );
        assert_eq!(offset(name, fall_back()?)?, -8 * HOUR, "{name}");
        assert_eq!(
            offset(name, at("2026-12-01T12:00:00Z")?)?,
            -8 * HOUR,
            "{name}"
        );
        assert_eq!(
            offset(name, at("2027-01-15T12:00:00Z")?)?,
            -8 * HOUR,
            "{name}"
        );
        assert_eq!(
            offset(name, at("2027-03-14T12:00:00Z")?)?,
            -7 * HOUR,
            "{name}"
        );
        assert_eq!(
            offset(name, at("2027-07-01T12:00:00Z")?)?,
            -7 * HOUR,
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn nine_in_the_morning_of_2026_12_01_in_british_columbia_is_16_00_utc() -> TestResult {
    let nine = NaiveDateTime::parse_from_str("2026-12-01 09:00", "%Y-%m-%d %H:%M")?;
    for (name, utc) in [
        // It was 17:00 UTC (10:00 in British Columbia) with tzdata 2025b.
        (VANCOUVER, "2026-12-01T16:00:00Z"),
        (CANADA_PACIFIC, "2026-12-01T16:00:00Z"),
        (LOS_ANGELES, "2026-12-01T17:00:00Z"),
        (TIJUANA, "2026-12-01T17:00:00Z"),
    ] {
        let typed = zone(name)?
            .from_local_datetime(&nine)
            .single()
            .ok_or("09:00")?;
        assert_eq!(typed.with_timezone(&Utc), at(utc)?, "{name}");
    }
    Ok(())
}

#[test]
fn a_day_added_in_vancouver_across_2026_11_01_is_24_hours_in_los_angeles_25() -> TestResult {
    let noon = NaiveDateTime::parse_from_str("2026-10-31 12:00", "%Y-%m-%d %H:%M")?;
    for (name, hours) in [(VANCOUVER, 24), (LOS_ANGELES, 25)] {
        let start = zone(name)?
            .from_local_datetime(&noon)
            .single()
            .ok_or("noon")?;
        let next = start.checked_add_days(Days::new(1)).ok_or("a day later")?;
        assert_eq!(next - start, Duration::hours(hours), "{name}");
        assert_eq!(
            next.format("%Y-%m-%d %H:%M").to_string(),
            "2026-11-01 12:00"
        );
    }
    Ok(())
}

#[test]
fn the_releases_after_2026b_are_here_too() -> TestResult {
    let december = at("2026-12-01T12:00:00Z")?;
    for (name, release, hours, written) in [
        // 2026c: Alberta stays on -06, named CST, from 2026-11-01.
        ("America/Edmonton", "2026c", -6, "CST"),
        // 2026c: Morocco is on +00 for good from 2026-09-20.
        ("Africa/Casablanca", "2026c", 0, "+00"),
        // 2026e: Manitoba stays on -05, named EST, from 2026-11-01.
        ("America/Winnipeg", "2026e", -5, "EST"),
        // 2026f: Cuba does not fall back on 2026-11-01.
        ("America/Havana", "2026f", -4, "CDT"),
    ] {
        assert_eq!(
            (offset(name, december)?, abbreviation(name, december)?),
            (hours * HOUR, written.to_string()),
            "{name}, as of {release}"
        );
    }
    Ok(())
}
