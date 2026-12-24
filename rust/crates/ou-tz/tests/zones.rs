//! What a zone is and how it reads times: its name, the wall times its clocks skip and
//! repeat, and what `%Z` writes.

use chrono::{DateTime, Days, LocalResult, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc};
use ou_tz::{tzdb_version, Tz, TzOffset, TZ_VARIANTS, UTC};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn zone(name: &str) -> Result<Tz, Box<dyn std::error::Error>> {
    Ok(name.parse()?)
}

fn wall(text: &str) -> Result<NaiveDateTime, Box<dyn std::error::Error>> {
    Ok(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S")?)
}

fn at(text: &str) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

/// An offset as seconds east of UTC and its abbreviation.
fn offset(offset: &TzOffset) -> (i32, &str) {
    (offset.fix().local_minus_utc(), offset.abbreviation())
}

/// Release `version` ("2026f") is `floor` or later: a year, then letters.
fn release_at_least(version: &str, floor: &str) -> bool {
    let split = |release: &str| {
        let letters = release.trim_start_matches(|c: char| c.is_ascii_digit());
        let year = release[..release.len() - letters.len()]
            .parse::<u32>()
            .ok()?;
        Some((year, letters.len(), letters.to_string()))
    };
    matches!((split(version), split(floor)), (Some(a), Some(b)) if a >= b)
}

#[test]
fn the_zones_are_iana_s_2026f_release_or_later() {
    assert!(
        release_at_least(tzdb_version(), "2026f"),
        "the bundled tz database is {}",
        tzdb_version()
    );
    assert!(release_at_least("2027a", "2026f"));
    assert!(release_at_least("2026z", "2026f"));
    assert!(!release_at_least("2026b", "2026f"));
    assert!(!release_at_least("2025z", "2026a"));
    assert!(!release_at_least("latest", "2026a"));
}

#[test]
fn utc_is_the_zone_named_utc_and_the_default() -> TestResult {
    assert_eq!(UTC, Tz::UTC);
    assert_eq!(Tz::default(), UTC);
    assert_eq!(UTC.name(), "UTC");
    assert_eq!(zone("UTC")?, UTC);
    let noon = at("2026-12-16T12:00:00Z")?;
    assert_eq!(
        noon.with_timezone(&UTC).format("%H:%M %Z").to_string(),
        "12:00 UTC"
    );
    // Etc/UTC is a zone of its own, as it was in chrono-tz.
    assert_ne!(zone("Etc/UTC")?, UTC);
    assert_eq!(zone("Etc/UTC")?.name(), "Etc/UTC");
    Ok(())
}

#[test]
fn a_zone_is_found_however_its_name_is_spelled_and_writes_itself_as_the_database_does() -> TestResult
{
    for known in TZ_VARIANTS.iter() {
        let name = known.name();
        for spelled in [
            name.to_string(),
            name.to_lowercase(),
            name.to_uppercase(),
            name.replace('/', "_"),
            format!(" {name}\n"),
        ] {
            assert_eq!(zone(&spelled)?, *known, "{spelled}");
        }
    }
    let new_york = zone("america/new_york")?;
    assert_eq!(new_york.name(), "America/New_York");
    assert_eq!(new_york.to_string(), "America/New_York");
    assert_eq!(format!("{new_york:?}"), "America/New_York");
    // A name of the past, which the Dashboard offered.
    assert_eq!(zone("US/Pacific-New")?, zone("America/Los_Angeles")?);
    for name in ["", "Nope/Zone", "Mars/Olympus_Mons"] {
        let error = name
            .parse::<Tz>()
            .err()
            .ok_or(format!("{name:?} is a zone"))?;
        assert_eq!(error.to_string(), "failed to parse timezone");
    }
    // IANA's placeholder for a machine with no zone set is not offered.
    assert!("Factory".parse::<Tz>().is_err());
    Ok(())
}

#[test]
fn an_old_name_is_a_zone_of_its_own_with_its_current_rules() -> TestResult {
    for (old, current) in [
        ("US/Eastern", "America/New_York"),
        ("Asia/Calcutta", "Asia/Kolkata"),
        ("Canada/Pacific", "America/Vancouver"),
        ("Europe/Kiev", "Europe/Kyiv"),
    ] {
        let (old_zone, current_zone) = (zone(old)?, zone(current)?);
        assert_ne!(old_zone, current_zone);
        assert_eq!(old_zone.name(), old);
        for instant in [
            "2024-01-15T12:00:00Z",
            "2024-07-15T12:00:00Z",
            "2027-01-15T12:00:00Z",
        ] {
            let instant = at(instant)?.naive_utc();
            assert_eq!(
                offset(&old_zone.offset_from_utc_datetime(&instant)),
                offset(&current_zone.offset_from_utc_datetime(&instant)),
                "{old} at {instant}"
            );
        }
    }
    Ok(())
}

#[test]
fn the_zone_list_is_every_zone_sorted_by_name_case_aside() -> TestResult {
    assert!(TZ_VARIANTS.len() >= 597, "{} zones", TZ_VARIANTS.len());
    for pair in TZ_VARIANTS.windows(2) {
        let (a, b) = (pair[0].name(), pair[1].name());
        assert!(
            a.to_ascii_lowercase() < b.to_ascii_lowercase(),
            "{a} before {b}"
        );
    }
    for listed in TZ_VARIANTS.iter() {
        assert_eq!(zone(listed.name())?, *listed);
    }
    for name in [
        "UTC",
        "America/Vancouver",
        "Canada/Pacific",
        "America/Coyhaique",
        "Zulu",
    ] {
        assert!(TZ_VARIANTS.contains(&zone(name)?), "{name}");
    }
    Ok(())
}

#[test]
fn a_wall_time_the_clocks_skip_is_none() -> TestResult {
    for (name, skipped, before, after) in [
        // New York springs forward from 02:00 to 03:00.
        (
            "America/New_York",
            "2026-03-08 02:30:00",
            "2026-03-08 01:59:59",
            "2026-03-08 03:00:00",
        ),
        // Lord Howe Island, by half an hour.
        (
            "Australia/Lord_Howe",
            "2026-10-04 02:15:00",
            "2026-10-04 01:59:59",
            "2026-10-04 02:30:00",
        ),
        // Sao Paulo sprang forward at midnight: 2018-11-04 began at 01:00.
        (
            "America/Sao_Paulo",
            "2018-11-04 00:30:00",
            "2018-11-03 23:59:59",
            "2018-11-04 01:00:00",
        ),
        // Samoa skipped a whole day crossing the date line.
        (
            "Pacific/Apia",
            "2011-12-30 12:00:00",
            "2011-12-29 23:59:59",
            "2011-12-31 00:00:00",
        ),
    ] {
        let tz = zone(name)?;
        assert_eq!(
            tz.from_local_datetime(&wall(skipped)?),
            LocalResult::None,
            "{name}"
        );
        assert!(
            tz.from_local_datetime(&wall(before)?).single().is_some(),
            "{name}"
        );
        assert!(
            tz.from_local_datetime(&wall(after)?).single().is_some(),
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn a_wall_time_the_clocks_repeat_is_ambiguous_the_earlier_first() -> TestResult {
    let new_york = zone("America/New_York")?;
    let LocalResult::Ambiguous(earlier, later) =
        new_york.from_local_datetime(&wall("2026-11-01 01:30:00")?)
    else {
        return Err("01:30 on 2026-11-01 happens twice in New York".into());
    };
    assert_eq!(earlier.with_timezone(&Utc), at("2026-11-01T05:30:00Z")?);
    assert_eq!(later.with_timezone(&Utc), at("2026-11-01T06:30:00Z")?);
    assert_eq!(offset(earlier.offset()), (-4 * 3600, "EDT"));
    assert_eq!(offset(later.offset()), (-5 * 3600, "EST"));

    // Lord Howe Island falls back by half an hour; Sydney by an hour.
    let lord_howe = zone("Australia/Lord_Howe")?;
    let LocalResult::Ambiguous(earlier, later) =
        lord_howe.offset_from_local_datetime(&wall("2026-04-05 01:45:00")?)
    else {
        return Err("01:45 on 2026-04-05 happens twice on Lord Howe Island".into());
    };
    assert_eq!(offset(&earlier), (11 * 3600, "+11"));
    assert_eq!(offset(&later), (10 * 3600 + 1800, "+1030"));
    Ok(())
}

#[test]
fn a_day_is_read_with_an_offset_it_has() -> TestResult {
    // A day that starts in a gap is read with the offset after it, as chrono-tz read it.
    let sao_paulo = zone("America/Sao_Paulo")?;
    let day = NaiveDate::from_ymd_opt(2018, 11, 4).ok_or("no such day")?;
    let LocalResult::Single(offset_of_day) = sao_paulo.offset_from_local_date(&day) else {
        return Err("2018-11-04 has one offset in Sao Paulo".into());
    };
    assert_eq!(offset(&offset_of_day), (-2 * 3600, "-02"));

    // A day with a fold is read with the earlier offset.
    let new_york = zone("America/New_York")?;
    let day = NaiveDate::from_ymd_opt(2026, 11, 1).ok_or("no such day")?;
    let LocalResult::Single(offset_of_day) = new_york.offset_from_local_date(&day) else {
        return Err("2026-11-01 has one offset in New York".into());
    };
    assert_eq!(offset(&offset_of_day), (-4 * 3600, "EDT"));

    let utc_day = new_york.offset_from_utc_date(&day);
    assert_eq!(offset(&utc_day), (-4 * 3600, "EDT"));
    Ok(())
}

#[test]
fn percent_z_writes_the_abbreviation_the_database_gives() -> TestResult {
    let instant = at("2026-07-01T12:00:00Z")?;
    for (name, written) in [
        ("America/New_York", "08:00 EDT -0400"),
        ("Europe/London", "13:00 BST +0100"),
        ("Asia/Kolkata", "17:30 IST +0530"),
        ("Asia/Dubai", "16:00 +04 +0400"),
        ("Asia/Kathmandu", "17:45 +0545 +0545"),
        ("Pacific/Chatham", "00:45 +1245 +1245"),
        ("UTC", "12:00 UTC +0000"),
    ] {
        let local = instant.with_timezone(&zone(name)?);
        assert_eq!(local.format("%H:%M %Z %z").to_string(), written, "{name}");
        assert_eq!(
            local.offset().to_string(),
            written.split(' ').nth(1).unwrap_or_default()
        );
        assert_eq!(local.offset().tz(), zone(name)?);
    }
    // A time and its zone written together, as chrono writes a DateTime.
    let new_york = instant.with_timezone(&zone("America/New_York")?);
    assert_eq!(new_york.to_string(), "2026-07-01 08:00:00 EDT");
    assert_eq!(format!("{new_york:?}"), "2026-07-01T08:00:00EDT");
    Ok(())
}

#[test]
fn a_time_in_a_zone_is_copy_and_moves_between_zones() -> TestResult {
    fn copy<T: Copy>(value: T) -> (T, T) {
        (value, value)
    }
    let berlin = zone("Europe/Berlin")?;
    let (a, b) = copy(
        berlin
            .with_ymd_and_hms(2026, 3, 29, 1, 30, 0)
            .single()
            .ok_or("01:30")?,
    );
    assert_eq!(a, b);
    // Into another zone and back: the same instant.
    let tokyo = a.with_timezone(&zone("Asia/Tokyo")?);
    assert_eq!(
        tokyo.format("%Y-%m-%d %H:%M %Z").to_string(),
        "2026-03-29 09:30 JST"
    );
    assert_eq!(tokyo.with_timezone(&berlin), a);
    // An hour later is 03:30 CEST: the clocks went forward at 02:00.
    let later = a + chrono::Duration::hours(1);
    assert_eq!(later.format("%H:%M %Z").to_string(), "03:30 CEST");
    // A day later on the calendar keeps the wall time.
    let next_day = a.checked_add_days(Days::new(1)).ok_or("a day later")?;
    assert_eq!(
        next_day.format("%Y-%m-%d %H:%M %Z").to_string(),
        "2026-03-30 01:30 CEST"
    );
    Ok(())
}

#[test]
fn times_past_what_the_database_covers_are_read_with_the_zone_s_rules() -> TestResult {
    let new_york = zone("America/New_York")?;
    // Daylight saving time goes on past 2037 and past 2100.
    for (instant, abbreviation) in [
        ("2099-07-01T12:00:00Z", "EDT"),
        ("2150-07-01T12:00:00Z", "EDT"),
        ("2150-01-01T12:00:00Z", "EST"),
    ] {
        let local = at(instant)?.with_timezone(&new_york);
        assert_eq!(local.offset().abbreviation(), abbreviation, "{instant}");
    }
    // The ends of what chrono holds read without a panic.
    let _ = DateTime::<Utc>::MAX_UTC.with_timezone(&new_york);
    let _ = DateTime::<Utc>::MIN_UTC.with_timezone(&new_york);
    assert!(new_york
        .offset_from_local_datetime(&NaiveDateTime::MAX)
        .single()
        .is_some());
    assert!(new_york
        .offset_from_local_datetime(&NaiveDateTime::MIN)
        .single()
        .is_some());
    Ok(())
}

#[test]
fn a_zone_tells_its_summer_time_and_when_its_clocks_change() -> TestResult {
    let berlin = zone("Europe/Berlin")?;
    let summer = at("2024-07-15T12:00:00Z")?;
    let winter = at("2024-01-15T12:00:00Z")?;
    assert!(summer.with_timezone(&berlin).offset().is_daylight());
    assert!(!winter.with_timezone(&berlin).offset().is_daylight());
    assert_eq!(
        berlin.change_before(summer),
        Some(at("2024-03-31T01:00:00Z")?)
    );
    assert_eq!(
        berlin.change_after(summer),
        Some(at("2024-10-27T01:00:00Z")?)
    );
    // India's clocks have not changed since 1945.
    let kolkata = zone("Asia/Kolkata")?;
    assert_eq!(kolkata.change_after(winter), None);
    assert!(kolkata.change_before(winter).is_some());
    assert_eq!(UTC.change_before(winter), None);
    Ok(())
}
