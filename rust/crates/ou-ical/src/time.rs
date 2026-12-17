//! The dates, times and durations a calendar writes.

use crate::component::Property;
use crate::zone::{Timezone, Zones};
use chrono::{Duration as Span, NaiveDate, NaiveDateTime, NaiveTime};
use std::cmp::Ordering;
use std::sync::Arc;

/// The zone a time is written in.
#[derive(Debug, Clone)]
pub(crate) enum Zone {
    /// None of its own: a date, a time on any wall, or one in a zone the file does not define.
    Floating,
    Utc,
    /// One the file defines (VTIMEZONE).
    Defined(Arc<Timezone>),
}

/// A date, or a time of one, as a calendar writes it.
#[derive(Debug, Clone)]
pub(crate) struct Time {
    /// What the wall clock of its zone says: midnight for a date.
    pub(crate) wall: NaiveDateTime,
    pub(crate) is_date: bool,
    pub(crate) zone: Zone,
    /// The zone's name as the file gives it, for a time in a zone it does not define.
    pub(crate) zone_name: Option<Arc<str>>,
}

impl Time {
    /// The value of `property`, or of one of the values it lists, read with its parameters: a
    /// date (`20261225`), a time in UTC (`20261103T080000Z`), or one on a wall clock, in the
    /// zone its TZID names when the file defines that.
    pub(crate) fn parse(value: &str, property: &Property, zones: &Zones) -> Option<Self> {
        let value = value.trim();
        if !is_time(value) {
            return Some(Self {
                wall: parse_date(value)?.and_time(NaiveTime::MIN),
                is_date: true,
                zone: Zone::Floating,
                zone_name: None,
            });
        }
        let (wall, is_utc) = parse_wall(value)?;
        let name = property.parameter("tzid").filter(|_| !is_utc);
        let zone = match name {
            _ if is_utc => Zone::Utc,
            Some(name) => match zones.named(name) {
                Some(zone) => Zone::Defined(zone),
                None if matches!(name, "UTC" | "GMT" | "Z") => Zone::Utc,
                None => Zone::Floating,
            },
            None => Zone::Floating,
        };
        Some(Self {
            wall,
            is_date: false,
            zone,
            zone_name: name.map(Arc::from),
        })
    }

    /// The seconds from the Unix epoch to it, a time with no zone read as UTC.
    pub(crate) fn instant(&self) -> i64 {
        let wall = self.wall.and_utc().timestamp();
        match &self.zone {
            Zone::Defined(zone) if !self.is_date => wall - zone.offset_at(wall),
            _ => wall,
        }
    }

    /// Whether the moment it is is known: in UTC, or in a zone the file defines.
    pub(crate) fn is_zoned(&self) -> bool {
        !self.is_date && !matches!(self.zone, Zone::Floating)
    }

    /// The same, at another time of the same zone's wall clock.
    pub(crate) fn at(&self, wall: NaiveDateTime) -> Self {
        Self {
            wall,
            ..self.clone()
        }
    }

    /// `span` later on the wall clock.
    pub(crate) fn plus(&self, span: Span) -> Option<Self> {
        Some(self.at(self.wall.checked_add_signed(span)?))
    }

    /// How it is written, as an override names the occurrence it replaces: its date, or its date
    /// and time, `Z` after a time in UTC.
    pub(crate) fn id(&self) -> String {
        match (self.is_date, &self.zone) {
            (true, _) => self.wall.format("%Y-%m-%d").to_string(),
            (false, Zone::Utc) => utc_id(self.wall),
            (false, _) => self.wall.format("%Y-%m-%dT%H:%M:%S").to_string(),
        }
    }

    /// How it is written in UTC.
    pub(crate) fn id_in_utc(&self) -> Option<String> {
        if self.is_date {
            return Some(self.id());
        }
        let wall = chrono::DateTime::from_timestamp(self.instant(), 0)?.naive_utc();
        Some(utc_id(wall))
    }

    /// Which of two times comes first.
    pub(crate) fn compare(&self, other: &Self) -> Ordering {
        self.instant().cmp(&other.instant())
    }
}

fn utc_id(wall: NaiveDateTime) -> String {
    wall.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Whether `value` is written as a time rather than a date.
fn is_time(value: &str) -> bool {
    value.contains(['T', 't'])
}

/// `20261225`, whatever follows it (a date some write with a `Z`).
fn parse_date(value: &str) -> Option<NaiveDate> {
    let digits = value.get(..8)?;
    let number = |from: usize, to: usize| -> Option<u32> {
        let part = digits.get(from..to)?;
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse().ok())
            .flatten()
    };
    let year = i32::try_from(number(0, 4)?).ok()?;
    NaiveDate::from_ymd_opt(year, number(4, 6)?, number(6, 8)?)
}

/// `20261103T080000`, and whether a `Z` says it is in UTC. The 24th hour is the next day's
/// first, and a leap second the next minute's.
fn parse_wall(value: &str) -> Option<(NaiveDateTime, bool)> {
    let date = parse_date(value)?;
    let time = value.get(9..15)?;
    if !time.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = |from: usize, to: usize| time.get(from..to)?.parse::<i64>().ok();
    let seconds = number(0, 2)? * 3600 + number(2, 4)? * 60 + number(4, 6)?;
    let wall = date
        .and_time(NaiveTime::MIN)
        .checked_add_signed(Span::seconds(seconds))?;
    let is_utc = value
        .get(15..)
        .is_some_and(|rest| rest.starts_with(['Z', 'z']));
    Some((wall, is_utc))
}

/// A length of time, `P1W`, `P1DT2H30M`, `-PT15M`: how far a wall clock moves on over it.
pub(crate) fn parse_duration(value: &str) -> Option<Span> {
    let value = value.trim();
    let (is_negative, value) = match value.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, value.strip_prefix('+').unwrap_or(value)),
    };
    let mut rest = value.strip_prefix(['P', 'p'])?;
    let mut seconds: i64 = 0;
    let mut parts = 0;
    while !rest.is_empty() {
        if let Some(time) = rest.strip_prefix(['T', 't']) {
            rest = time;
            continue;
        }
        let digits = rest.find(|character: char| !character.is_ascii_digit())?;
        let (number, unit) = rest.split_at(digits);
        let mut unit_and_rest = unit.chars();
        let of_unit = match unit_and_rest.next()?.to_ascii_uppercase() {
            'W' => 7 * 86_400,
            'D' => 86_400,
            'H' => 3_600,
            'M' => 60,
            'S' => 1,
            _ => return None,
        };
        let length = number.parse::<i64>().ok()?.checked_mul(of_unit)?;
        seconds = seconds.checked_add(length)?;
        parts += 1;
        rest = unit_and_rest.as_str();
    }
    if parts == 0 {
        return None;
    }
    Span::try_seconds(if is_negative { -seconds } else { seconds })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(value: &str) -> Option<Time> {
        Time::parse(value, &Property::default(), &Zones::default())
    }

    #[test]
    fn a_date_and_a_time_are_told_apart_by_how_they_are_written() -> Result<(), &'static str> {
        let date = time("20261225").ok_or("a date")?;
        assert!(date.is_date);
        assert_eq!(date.id(), "2026-12-25");
        assert!(!date.is_zoned());
        // Google has written dates with a Z.
        assert!(time("20261225Z").is_some_and(|date| date.is_date));

        let utc = time("20261103T080000Z").ok_or("a time in UTC")?;
        assert_eq!(utc.id(), "2026-11-03T08:00:00Z");
        assert_eq!(utc.instant(), 1_793_692_800);
        assert!(utc.is_zoned());

        let wall = time("20261103T080000").ok_or("a time on a wall")?;
        assert_eq!(wall.id(), "2026-11-03T08:00:00");
        assert_eq!(wall.id_in_utc().as_deref(), Some("2026-11-03T08:00:00Z"));
        assert_eq!(wall.compare(&utc), Ordering::Equal);
        assert!(!wall.is_zoned());

        let end_of_day = time("20261103T240000").ok_or("the 24th hour")?;
        assert_eq!(end_of_day.id(), "2026-11-04T00:00:00");
        Ok(())
    }

    #[test]
    fn what_is_no_date_is_none() {
        for value in [
            "",
            "tomorrow",
            "2026110",
            "20261301",
            "20260230",
            "20261103T08",
            "20261103T0800",
            "2026110aT080000",
            "20261103T08000é",
            "+0261103T080000",
        ] {
            assert!(time(value).is_none(), "{value}");
        }
    }

    #[test]
    fn durations_are_read_in_every_unit() {
        let seconds = |value: &str| parse_duration(value).map(|span| span.num_seconds());
        assert_eq!(seconds("PT2H30M"), Some(9_000));
        assert_eq!(seconds("P1DT1S"), Some(86_401));
        assert_eq!(seconds("P2W"), Some(14 * 86_400));
        assert_eq!(seconds("-PT15M"), Some(-900));
        assert_eq!(seconds("+P1D"), Some(86_400));
        for value in [
            "",
            "P",
            "PT",
            "1D",
            "P1",
            "PT1X",
            "P99999999999999999D",
            "PT99999999999999999999S",
        ] {
            assert_eq!(seconds(value), None, "{value}");
        }
    }
}
