//! ou-tz answers as chrono-tz 0.10.4 did wherever IANA's data has not changed since 2025b,
//! the release chrono-tz bundled. `fixtures/chrono_tz_0_10_4.txt` holds what chrono-tz
//! itself answered, written before it left the workspace (#14528): every zone it had at 25
//! instants from 1976 to 2025, and the wall times at the edges of the clock changes of 21
//! zones.

use chrono::{DateTime, LocalResult, NaiveDateTime, Offset, TimeZone, Utc};
use ou_tz::{Tz, TzOffset, TZ_VARIANTS};
use std::collections::HashSet;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FIXTURE: &str = include_str!("fixtures/chrono_tz_0_10_4.txt");

/// The fixture's lines of one kind ("utc", "local"), each without its kind.
fn lines<'a>(kind: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    FIXTURE
        .lines()
        .filter_map(move |line| line.strip_prefix(kind)?.strip_prefix(' '))
}

/// An offset as the fixture writes it: seconds east of UTC, then its abbreviation.
fn answer(offset: &TzOffset) -> String {
    format!(
        "{}/{}",
        offset.fix().local_minus_utc(),
        offset.abbreviation()
    )
}

/// What `offset_from_local_datetime` answered, as the fixture writes it.
fn local_answer(result: LocalResult<TzOffset>) -> String {
    match result {
        LocalResult::None => "none".to_string(),
        LocalResult::Single(offset) => format!("single {}", answer(&offset)),
        LocalResult::Ambiguous(earlier, later) => {
            format!("ambiguous {} {}", answer(&earlier), answer(&later))
        }
    }
}

/// The fixture's instants, in order.
fn instants() -> Result<Vec<DateTime<Utc>>, Box<dyn std::error::Error>> {
    let line = lines("instants")
        .next()
        .ok_or("the fixture names no instants")?;
    line.split(' ')
        .map(|text| Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc)))
        .collect()
}

/// A utc line's answers, one per instant: "0/GMT*3" is "0/GMT" three times.
fn expand(answers: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut out = Vec::new();
    for item in answers.split(' ') {
        let (value, count) = match item.split_once('*') {
            Some((value, count)) => (value, count.parse::<usize>()?),
            None => (item, 1),
        };
        out.extend(std::iter::repeat_n(value.to_string(), count));
    }
    Ok(out)
}

#[test]
fn every_zone_chrono_tz_had_is_a_zone_by_the_same_name() -> TestResult {
    let names: Vec<&str> = lines("utc")
        .filter_map(|line| line.split(' ').next())
        .collect();
    assert_eq!(names.len(), 597, "chrono-tz 0.10.4 had 597 zones");

    let lost: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| name.parse::<Tz>().map(Tz::name) != Ok(*name))
        .collect();
    assert_eq!(
        lost,
        Vec::<&str>::new(),
        "zones chrono-tz had and ou-tz has not"
    );

    // A release may add zones, never take one away: a schedule saved in one keeps it.
    let zones: HashSet<&str> = TZ_VARIANTS.iter().map(|zone| zone.name()).collect();
    assert!(names.iter().all(|name| zones.contains(name)));
    Ok(())
}

#[test]
fn every_zone_has_the_offset_and_abbreviation_chrono_tz_gave_it() -> TestResult {
    let instants = instants()?;
    assert_eq!(instants.len(), 25);
    let mut differ = Vec::new();
    let mut checked = 0;
    for line in lines("utc") {
        let (name, answers) = line.split_once(' ').ok_or("a utc line without answers")?;
        let zone: Tz = name.parse()?;
        let expected = expand(answers)?;
        assert_eq!(expected.len(), instants.len(), "{name}'s answers");
        for (instant, expected) in instants.iter().zip(expected) {
            // What %Z writes, as chrono-tz's were read with it.
            let local = instant.with_timezone(&zone);
            let got = format!(
                "{}/{}",
                local.offset().fix().local_minus_utc(),
                local.format("%Z")
            );
            checked += 1;
            if got != expected {
                differ.push(format!("{name} at {instant}: {got}, chrono-tz {expected}"));
            }
        }
    }
    assert_eq!(checked, 597 * 25);
    assert_eq!(differ, Vec::<String>::new());
    Ok(())
}

#[test]
fn wall_times_at_clock_changes_read_as_chrono_tz_read_them() -> TestResult {
    let mut differ = Vec::new();
    let mut checked = 0;
    let mut kinds = HashSet::new();
    for line in lines("local") {
        let mut words = line.splitn(3, ' ');
        let (Some(name), Some(wall), Some(expected)) = (words.next(), words.next(), words.next())
        else {
            return Err(format!("a local line without its answer: {line}").into());
        };
        let zone: Tz = name.parse()?;
        let wall = NaiveDateTime::parse_from_str(wall, "%Y-%m-%dT%H:%M:%S")?;
        let got = local_answer(zone.offset_from_local_datetime(&wall));
        checked += 1;
        kinds.insert(expected.split(' ').next().unwrap_or_default().to_string());
        if got != expected {
            differ.push(format!("{name} {wall}: {got}, chrono-tz {expected}"));
        }
    }
    assert!(checked > 500, "{checked} wall times");
    // Gaps, folds and the times either side of them are all there.
    assert_eq!(kinds.len(), 3, "{kinds:?}");
    assert_eq!(differ, Vec::<String>::new());
    Ok(())
}
