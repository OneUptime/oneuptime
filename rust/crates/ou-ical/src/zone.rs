//! The time zones a calendar defines (VTIMEZONE), and the IANA zones it names.

use crate::component::Component;
use crate::recurrence::Rule;
use crate::time::Time;
use chrono::{DateTime, Duration as Span, NaiveDateTime, Utc};
use ou_tz::{Tz, TZ_VARIANTS};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

/// The most changes of clocks worked out of a calendar's zones across the entire `.ics` file.
/// A zone that has had two a year since 1601, as Exchange writes them, has under a thousand, and
/// each counts twice. The calendar of an international team names dozens of zones.
pub(crate) const MAX_CHANGES: u64 = 100_000;

/// A zone a calendar defines: when its clocks change, in order.
#[derive(Debug)]
pub(crate) struct Timezone {
    changes: Vec<Change>,
}

/// A change of a zone's clocks, its offsets in seconds east of UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Change {
    /// When, in seconds from the Unix epoch.
    at: i64,
    /// The offset from then on.
    offset: i64,
    /// The offset until then.
    previous: i64,
}

impl Timezone {
    /// The offset in force when the zone's clocks say `wall` (seconds, read as if UTC's). A time
    /// the clocks repeat is resolved to its first (earliest) occurrence per RFC 5545 §3.3.5
    /// (matching [`instant_in`]), and one they skip is read as the clocks after it are.
    pub(crate) fn offset_at(&self, wall: i64) -> i64 {
        let reached = self
            .changes
            .partition_point(|change| change.at + change.offset.min(change.previous) <= wall);
        let Some(change) = reached
            .checked_sub(1)
            .and_then(|index| self.changes.get(index))
        else {
            // Before the first change it tells of.
            return self.changes.first().map_or(0, |first| first.previous);
        };
        let is_repeated = change.offset < change.previous && wall < change.at + change.previous;
        if is_repeated {
            return change.previous;
        }
        change.offset
    }

    /// The zone `component` defines, its changes worked out up to `horizon`; `changes_left` and
    /// `periods_left` are shared across all `VCALENDAR`s in the input.
    fn read(
        component: &Component,
        horizon: NaiveDateTime,
        changes_left: &Cell<u64>,
        periods_left: &Cell<u64>,
    ) -> Self {
        let mut changes = Vec::new();
        for observance in &component.components {
            changes.extend(
                changes_of(observance, horizon, changes_left, periods_left).unwrap_or_default(),
            );
        }
        changes.sort_unstable_by_key(|change| change.at);
        Self { changes }
    }
}

/// The changes to a zone's standard or daylight saving time: at its start, at each RDATE, and
/// whenever its rule says. `None` for one that does not say from what to what, or when.
fn changes_of(
    observance: &Component,
    horizon: NaiveDateTime,
    changes_left: &Cell<u64>,
    periods_left: &Cell<u64>,
) -> Option<Vec<Change>> {
    let zones = Zones::default();
    let time_of = |name: &str| {
        let property = observance.first(name)?;
        Time::parse(&property.value, property, &zones)
    };
    let start = time_of("dtstart")?.wall;
    let offset = parse_offset(&observance.first("tzoffsetto")?.value)?;
    let previous = parse_offset(&observance.first("tzoffsetfrom")?.value)?;
    let at = |at: i64| Change {
        at,
        offset,
        previous,
    };
    // Its times are on the clock it is leaving.
    let on_wall = |wall: NaiveDateTime| at(wall.and_utc().timestamp() - previous);

    let mut changes = vec![on_wall(start)];
    'rdates: for property in observance.all("rdate") {
        for value in property.value.split(',') {
            let left = changes_left.get();
            let p_left = periods_left.get();
            if left == 0 || p_left == 0 {
                break 'rdates;
            }
            changes_left.set(left - 1);
            periods_left.set(p_left - 1);
            let Some(time) = Time::parse(value, property, &zones) else {
                continue;
            };
            changes.push(if time.is_date {
                on_wall(time.wall.date().and_time(start.time()))
            } else if time.is_zoned() {
                at(time.instant())
            } else {
                on_wall(time.wall)
            });
        }
    }
    let rule = observance
        .first("rrule")
        .and_then(|property| Rule::parse(&property.value));
    if let Some(rule) = rule {
        // Real DST observances change at most on yearly/monthly/weekly rules without sub-day
        // BYHOUR/BYMINUTE/BYSECOND expansions; reject Daily/Hourly/Minutely/Secondly or sub-day
        // time expansions in VTIMEZONE to prevent CPU exhaustion.
        if matches!(
            rule.frequency,
            crate::recurrence::Frequency::Yearly
                | crate::recurrence::Frequency::Monthly
                | crate::recurrence::Frequency::Weekly
        ) && rule.by_hour.is_empty()
            && rule.by_minute.is_empty()
            && rule.by_second.is_empty()
        {
            let is_over = |change: &Change, wall: NaiveDateTime| {
                rule.until.as_ref().is_some_and(|until| {
                    if until.is_zoned() {
                        change.at > until.instant()
                    } else {
                        wall > until.wall
                    }
                })
            };
            let mut seen: std::collections::HashSet<(i64, i64, i64)> = changes
                .iter()
                .map(|c| (c.at, c.offset, c.previous))
                .collect();
            for wall in rule.occurrences(start, false, horizon, changes_left) {
                let left = changes_left.get();
                let p_left = periods_left.get();
                if left == 0 || p_left == 0 {
                    break;
                }
                changes_left.set(left - 1);
                periods_left.set(p_left - 1);
                let change = on_wall(wall);
                if is_over(&change, wall) {
                    break;
                }
                if seen.insert((change.at, change.offset, change.previous)) {
                    changes.push(change);
                }
            }
        }
    }
    Some(changes)
}

/// `+0200`, `-0330`, `+053000` (the seconds aside), in seconds.
fn parse_offset(value: &str) -> Option<i64> {
    let value = value.trim();
    let (sign, digits) = match value.split_at_checked(1)? {
        ("-", digits) => (-1, digits),
        ("+", digits) => (1, digits),
        _ => (1, value),
    };
    if digits.len() < 4 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = |from: usize, to: usize| digits.get(from..to)?.parse::<i64>().ok();
    Some(sign * (number(0, 2)? * 3600 + number(2, 4)? * 60))
}

/// The zones a calendar defines, each worked out when it is first used.
#[derive(Debug, Default)]
pub(crate) struct Zones<'c> {
    defined: HashMap<String, &'c Component>,
    read: RefCell<HashMap<String, Arc<Timezone>>>,
    horizon: NaiveDateTime,
    changes_left: Option<&'c Cell<u64>>,
    periods_left: Option<&'c Cell<u64>>,
}

impl<'c> Zones<'c> {
    /// The zones `calendar` defines, for times up to `horizon`, sharing `changes_left` and
    /// `periods_left` across all root calendars in the file.
    pub(crate) fn of(
        calendar: &'c Component,
        horizon: NaiveDateTime,
        changes_left: &'c Cell<u64>,
        periods_left: &'c Cell<u64>,
    ) -> Self {
        let mut defined = HashMap::new();
        for component in &calendar.components {
            if component.name == "vtimezone" && component.has("tzid") {
                defined.entry(component.text("tzid")).or_insert(component);
            }
        }
        Self {
            defined,
            read: RefCell::default(),
            // The zones' own rules are followed a year past the last time read by them.
            horizon: horizon
                .checked_add_signed(Span::days(366))
                .unwrap_or(horizon),
            changes_left: Some(changes_left),
            periods_left: Some(periods_left),
        }
    }

    /// The zone the calendar defines as `name`.
    pub(crate) fn named(&self, name: &str) -> Option<Arc<Timezone>> {
        let component = self.defined.get(name)?;
        if let Some(zone) = self.read.borrow().get(name) {
            return Some(Arc::clone(zone));
        }
        let fallback_changes = Cell::new(MAX_CHANGES);
        let fallback_periods = Cell::new(MAX_CHANGES);
        let zone = Arc::new(Timezone::read(
            component,
            self.horizon,
            self.changes_left.unwrap_or(&fallback_changes),
            self.periods_left.unwrap_or(&fallback_periods),
        ));
        self.read
            .borrow_mut()
            .insert(name.to_string(), Arc::clone(&zone));
        Some(zone)
    }

    /// Whether the calendar's zones took more to work out than they may.
    pub(crate) fn took_too_much(&self) -> bool {
        !self.defined.is_empty()
            && (self.changes_left.is_some_and(|left| left.get() == 0)
                || self.periods_left.is_some_and(|left| left.get() == 0))
    }
}

/// Maximum byte length of any valid IANA timezone identifier (longest in tzdb is < 40 bytes).
const MAX_IANA_ZONE_NAME_BYTES: usize = 64;

/// The IANA zone a TZID names: `America/New_York` as it is, and the old Mozilla prefixes
/// (`/mozilla.org/20050126_1/America/New_York`) cut off. Windows names (`W. Europe Standard
/// Time`) come with a VTIMEZONE in every calendar that uses them.
pub(crate) fn iana_zone(name: &str) -> Option<Tz> {
    let name = name.trim();
    if name.len() <= MAX_IANA_ZONE_NAME_BYTES {
        if let Some(zone) = zone_called(name) {
            return Some(zone);
        }
    }
    // Valid IANA identifiers have at most 3 `/`-separated components (e.g.
    // `America/Argentina/Buenos_Aires`), so only the last 3 non-empty trailing segments can ever
    // form a valid suffix; checking from 3 down to 1 avoids O(L^2) allocation on crafted TZIDs.
    let mut tail: [&str; 3] = [""; 3];
    let mut count = 0usize;
    for part in name.rsplit('/').filter(|part| !part.is_empty()).take(3) {
        tail[count] = part;
        count += 1;
    }
    for segs in (1..=count).rev() {
        let mut candidate = String::new();
        let mut too_long = false;
        for idx in (0..segs).rev() {
            if !candidate.is_empty() {
                candidate.push('/');
            }
            if candidate.len().saturating_add(tail[idx].len()) > MAX_IANA_ZONE_NAME_BYTES {
                too_long = true;
                break;
            }
            candidate.push_str(tail[idx]);
        }
        if !too_long && candidate != name {
            if let Some(zone) = zone_called(&candidate) {
                return Some(zone);
            }
        }
    }
    None
}

/// The zone called `name`, however it is capitalized.
fn zone_called(name: &str) -> Option<Tz> {
    name.parse().ok().or_else(|| {
        TZ_VARIANTS
            .iter()
            .find(|zone| zone.name().eq_ignore_ascii_case(name))
            .copied()
    })
}

/// The moment `zone`'s clocks say `wall`: the first of the two when they repeat it, and the time
/// as long after the change when they skip it (`Tz::try_moment_of`).
pub(crate) fn instant_in(zone: Tz, wall: NaiveDateTime) -> Option<DateTime<Utc>> {
    zone.try_moment_of(wall)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::parse;

    /// Central European Time as Exchange writes it.
    const W_EUROPE: &str = "BEGIN:VCALENDAR\nBEGIN:VTIMEZONE\nTZID:W. Europe Standard Time\nBEGIN:STANDARD\nDTSTART:16010101T030000\nTZOFFSETFROM:+0200\nTZOFFSETTO:+0100\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=10\nEND:STANDARD\nBEGIN:DAYLIGHT\nDTSTART:16010101T020000\nTZOFFSETFROM:+0100\nTZOFFSETTO:+0200\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=3\nEND:DAYLIGHT\nEND:VTIMEZONE\nEND:VCALENDAR";

    fn wall(value: &str) -> Result<NaiveDateTime, chrono::ParseError> {
        NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M")
    }

    /// The zone `name` of `text`, for times up to the end of 2030.
    fn zone(text: &str, name: &str) -> Result<Arc<Timezone>, String> {
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        let calendars = parse(&lines).map_err(|_| "malformed")?;
        let calendar = calendars.first().ok_or("no calendar")?;
        let horizon = wall("2030-12-31 00:00").map_err(|error| error.to_string())?;
        let changes_left = Cell::new(MAX_CHANGES);
        let periods_left = Cell::new(MAX_CHANGES);
        Zones::of(calendar, horizon, &changes_left, &periods_left)
            .named(name)
            .ok_or_else(|| "no zone".to_string())
    }

    fn offset(zone: &Timezone, at: &str) -> Result<i64, String> {
        let at = wall(at).map_err(|error| error.to_string())?;
        Ok(zone.offset_at(at.and_utc().timestamp()) / 60)
    }

    #[test]
    fn a_zone_changes_its_clocks_when_its_rules_say() -> Result<(), String> {
        let berlin = zone(W_EUROPE, "W. Europe Standard Time")?;
        for (at, minutes) in [
            ("2026-01-15 12:00", 60),
            ("2026-03-29 01:59", 60),
            // Skipped: 02:00 to 03:00.
            ("2026-03-29 02:30", 120),
            ("2026-03-29 03:00", 120),
            ("2026-10-25 01:59", 120),
            // Repeated: 02:00 to 03:00, first occurrence (RFC 5545 §3.3.5, matching IANA).
            ("2026-10-25 02:30", 120),
            ("2026-10-25 03:00", 60),
            ("2030-07-01 00:00", 120),
        ] {
            assert_eq!(offset(&berlin, at)?, minutes, "{at}");
        }
        assert!(zone(W_EUROPE, "Europe/Berlin").is_err());
        Ok(())
    }

    /// A zone that tells only of its latest changes, one of them by date and one in UTC.
    #[test]
    fn a_zone_may_list_its_changes() -> Result<(), String> {
        let text = "BEGIN:VCALENDAR\nBEGIN:VTIMEZONE\nTZID:Here\nBEGIN:DAYLIGHT\nDTSTART:20260329T020000\nTZOFFSETFROM:+0100\nTZOFFSETTO:+0200\nRDATE;VALUE=DATE:20270328\nEND:DAYLIGHT\nBEGIN:STANDARD\nDTSTART:20261025T030000\nTZOFFSETFROM:+0200\nTZOFFSETTO:+0100\nRDATE:20271031T010000Z,nonsense\nEND:STANDARD\nBEGIN:STANDARD\nDTSTART:20250101T000000\nEND:STANDARD\nEND:VTIMEZONE\nEND:VCALENDAR";
        let here = zone(text, "Here")?;
        for (at, minutes) in [
            // Before the first change it tells of: the offset that one leaves.
            ("2026-01-15 12:00", 60),
            ("2026-07-01 12:00", 120),
            ("2026-12-01 12:00", 60),
            ("2027-03-28 01:59", 60),
            ("2027-03-28 03:00", 120),
            ("2027-10-31 01:59", 120),
            ("2027-10-31 02:00", 120),
            ("2027-10-31 03:00", 60),
        ] {
            assert_eq!(offset(&here, at)?, minutes, "{at}");
        }
        Ok(())
    }

    /// Its rule ends with UNTIL, in UTC or on its own clock.
    #[test]
    fn a_zones_rule_may_end() -> Result<(), String> {
        for until in ["20260329T010000Z", "20260329T020000"] {
            let text = format!("BEGIN:VCALENDAR\nBEGIN:VTIMEZONE\nTZID:Here\nBEGIN:DAYLIGHT\nDTSTART:20250330T020000\nTZOFFSETFROM:+0100\nTZOFFSETTO:+0200\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU;UNTIL={until}\nEND:DAYLIGHT\nBEGIN:STANDARD\nDTSTART:20251026T030000\nTZOFFSETFROM:+0200\nTZOFFSETTO:+0100\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\nEND:STANDARD\nEND:VTIMEZONE\nEND:VCALENDAR");
            let here = zone(&text, "Here")?;
            assert_eq!(offset(&here, "2026-07-01 12:00")?, 120, "{until}");
            assert_eq!(offset(&here, "2027-07-01 12:00")?, 60, "{until}");
        }
        Ok(())
    }

    #[test]
    fn offsets_are_read_as_written() {
        assert_eq!(parse_offset("+0200"), Some(7_200));
        assert_eq!(parse_offset("-0330"), Some(-12_600));
        assert_eq!(parse_offset(" 0100"), Some(3_600));
        assert_eq!(parse_offset("+013045"), Some(5_400));
        for value in ["", "+", "+1", "+02:00", "two hours"] {
            assert_eq!(parse_offset(value), None, "{value}");
        }
    }

    #[test]
    fn a_tzid_names_an_iana_zone_however_it_is_dressed() {
        let named = |name: &str| iana_zone(name).map(Tz::name);
        assert_eq!(named("Europe/Berlin"), Some("Europe/Berlin"));
        assert_eq!(named(" europe/berlin "), Some("Europe/Berlin"));
        assert_eq!(
            named("/mozilla.org/20070129_1/Europe/Berlin"),
            Some("Europe/Berlin")
        );
        assert_eq!(named("W. Europe Standard Time"), None);
        assert_eq!(named("Mars/Olympus_Mons"), None);
        assert_eq!(named(""), None);
    }

    #[test]
    fn a_time_the_clocks_skip_or_repeat_is_one_moment() -> Result<(), String> {
        let berlin = iana_zone("Europe/Berlin").ok_or("no zone")?;
        let at = |value: &str| -> Result<String, String> {
            let wall = wall(value).map_err(|error| error.to_string())?;
            let at = instant_in(berlin, wall).ok_or("no moment")?;
            Ok(at.format("%Y-%m-%d %H:%M").to_string())
        };
        // 02:30 on 29 March 2026 does not exist: the clocks go from 02:00 to 03:00.
        assert_eq!(at("2026-03-29 02:30")?, "2026-03-29 01:30");
        assert_eq!(at("2026-10-25 02:30")?, "2026-10-25 00:30");
        assert_eq!(at("2026-07-01 12:00")?, "2026-07-01 10:00");
        Ok(())
    }

    #[test]
    fn vtimezone_and_iana_resolve_dst_fallback_ambiguity_identically() -> Result<(), String> {
        let ny_vtz = concat!(
            "BEGIN:VCALENDAR\n",
            "BEGIN:VTIMEZONE\n",
            "TZID:Eastern Standard Time\n",
            "BEGIN:DAYLIGHT\n",
            "DTSTART:20070311T020000\n",
            "TZOFFSETFROM:-0500\n",
            "TZOFFSETTO:-0400\n",
            "RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU\n",
            "END:DAYLIGHT\n",
            "BEGIN:STANDARD\n",
            "DTSTART:20071104T020000\n",
            "TZOFFSETFROM:-0400\n",
            "TZOFFSETTO:-0500\n",
            "RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU\n",
            "END:STANDARD\n",
            "END:VTIMEZONE\n",
            "END:VCALENDAR"
        );
        let vtz = zone(ny_vtz, "Eastern Standard Time")?;
        let iana = iana_zone("America/New_York").ok_or("no America/New_York")?;

        for local in [
            "2026-11-01 00:30",
            "2026-11-01 01:00",
            "2026-11-01 01:30",
            "2026-11-01 01:59",
            "2026-11-01 02:00",
            "2026-11-01 02:30",
        ] {
            let dt = wall(local).map_err(|e| e.to_string())?;
            let vtz_utc = dt.and_utc().timestamp() - vtz.offset_at(dt.and_utc().timestamp());
            let iana_utc = instant_in(iana, dt).ok_or("no iana instant")?.timestamp();
            assert_eq!(
                vtz_utc, iana_utc,
                "VTIMEZONE vs IANA mismatch at {local} in America/New_York"
            );
        }
        // 2026-11-01 01:30 EDT = 2026-11-01 05:30 UTC (first occurrence).
        let ambiguous = wall("2026-11-01 01:30").map_err(|e| e.to_string())?;
        assert_eq!(
            ambiguous.and_utc().timestamp() - vtz.offset_at(ambiguous.and_utc().timestamp()),
            wall("2026-11-01 05:30")
                .map_err(|e| e.to_string())?
                .and_utc()
                .timestamp()
        );
        Ok(())
    }

    #[test]
    fn vtimezone_rejects_high_frequency_rules_and_bounds_rdate_transitions() -> Result<(), String> {
        let mut rdates = String::new();
        for day in 1..=28 {
            rdates.push_str(&format!("202601{day:02}T020000,"));
        }
        rdates.pop();
        let text = format!(
            concat!(
                "BEGIN:VCALENDAR\n",
                "BEGIN:VTIMEZONE\n",
                "TZID:EvilZone\n",
                "BEGIN:DAYLIGHT\n",
                "DTSTART:20260101T000000\n",
                "TZOFFSETFROM:+0000\n",
                "TZOFFSETTO:+0100\n",
                "RRULE:FREQ=SECONDLY\n",
                "RDATE:{rdates}\n",
                "END:DAYLIGHT\n",
                "END:VTIMEZONE\n",
                "END:VCALENDAR"
            ),
            rdates = rdates
        );
        let z = zone(&text, "EvilZone")?;
        // FREQ=SECONDLY is ignored; only DTSTART + bounded RDATEs are retained.
        assert!(z.changes.len() <= MAX_CHANGES as usize);
        assert_eq!(z.changes.len(), 29);
        Ok(())
    }
}
