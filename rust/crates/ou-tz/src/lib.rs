//! The time zones the server works out times in: every zone of the IANA time zone database,
//! as the copy `jiff-tzdb` bundles has it ([`tzdb_version`]), read with jiff.
//!
//! [`Tz`] names a zone ("America/Vancouver", or an old name such as "Canada/Pacific", which
//! is a zone of its own) and is chrono's [`TimeZone`], with the answers chrono-tz's `Tz` gave
//! before it (#14528): `at.with_timezone(&zone)` is `at` on the zone's clock, a wall time the
//! clocks skip is [`LocalResult::None`] and one they repeat [`LocalResult::Ambiguous`], the
//! earlier first, and `%Z` writes the abbreviation the database gives ("PDT", "MST", "IST",
//! or a number such as "+0545" where the zone has no letters).
//!
//! Why not chrono-tz: it bundles tzdata 2025b and has had no release since July 2025, so
//! British Columbia's move to permanent UTC-7 (2026b) put every time the server worked out
//! there an hour off from 2026-11-01. jiff-tzdb is released with each IANA release: to bring
//! the zones up to date, `cargo update -p jiff-tzdb` in `rust/` and in `ee/Rust/`. The Time
//! Zone Data workflow (`Scripts/TimeZoneData/CheckTimeZoneData.js`) reads the release the
//! Cargo lockfiles pin and says when one is due.
//!
//! Only the bundled copy is read, never the host's zoneinfo, so every server - an image, a
//! node of a cluster, a developer's laptop - works out the same times.

use chrono::{
    DateTime, FixedOffset, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeZone, Utc,
};
use jiff::tz::AmbiguousOffset;
use jiff::Timestamp;
use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;

mod reach;

pub use reach::{earlier, is_on_calendar, later, latest, EARLIEST};

/// IANA's placeholder for a machine whose zone was never set ("-00"): no zone of a place,
/// and no zone chrono-tz or moment-timezone offered, so not one here either.
const FACTORY: &str = "Factory";

/// The release of the IANA time zone database the zones come from, such as "2026f".
#[cfg(any(test, feature = "testkit"))]
pub fn tzdb_version() -> &'static str {
    jiff_tzdb::VERSION
}

/// A zone of the IANA time zone database, by the name it was found by.
///
/// An old name (a link, such as "US/Eastern" or "Asia/Calcutta") is a zone of its own, with
/// the rules of the zone it links to and its own [`name`](Tz::name), as it was in chrono-tz.
/// A `Tz` is a small `Copy` handle; it means a zone in this process only.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Tz(u16);

/// [`Tz::UTC`].
pub const UTC: Tz = Tz::UTC;

/// Every zone, sorted by name, case aside ("Africa/Abidjan", ..., "UTC", ..., "Zulu"): what
/// chrono-tz's `TZ_VARIANTS` was.
pub static TZ_VARIANTS: LazyLock<Vec<Tz>> = LazyLock::new(|| DATABASE.variants.clone());

impl Tz {
    /// Coordinated Universal Time, the zone named "UTC".
    pub const UTC: Tz = Tz(0);

    /// The zone's name as the database spells it ("America/Vancouver").
    pub fn name(self) -> &'static str {
        DATABASE
            .zones
            .get(usize::from(self.0))
            .map_or("UTC", |zone| zone.name)
    }

    /// The zone's rules.
    fn rules(self) -> &'static jiff::tz::TimeZone {
        static UTC_RULES: jiff::tz::TimeZone = jiff::tz::TimeZone::UTC;
        DATABASE
            .zones
            .get(usize::from(self.0))
            .map_or(&UTC_RULES, |zone| &zone.rules)
    }

    /// The offset in force at the instant `utc_seconds` after the Unix epoch.
    fn offset_at(self, utc_seconds: i64) -> TzOffset {
        let info = self.rules().to_offset_info(timestamp(utc_seconds));
        TzOffset {
            tz: self,
            offset: fixed_offset(info.offset()),
            abbreviation: Abbreviation::new(info.abbreviation()),
            is_daylight: info.dst().is_dst(),
        }
    }

    /// The last change of the zone's clocks before `at`, if there was one.
    pub fn change_before(self, at: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let change = self.rules().preceding(timestamp(at.timestamp())).next()?;
        DateTime::from_timestamp(change.timestamp().as_second(), 0)
    }

    /// The next change of the zone's clocks after `at`, if there is one.
    pub fn change_after(self, at: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let change = self.rules().following(timestamp(at.timestamp())).next()?;
        DateTime::from_timestamp(change.timestamp().as_second(), 0)
    }

    /// The UTC instant that this zone's clock reads as `local`, matching `moment-timezone`:
    /// - an unambiguous wall time maps to its UTC instant;
    /// - a repeated fall-back wall time maps to its earlier occurrence (offset before the change);
    /// - a skipped spring-forward wall time is read with the offset in force before the skip, so
    ///   it moves forward by the exact size of the jump (30 minutes in `Australia/Lord_Howe`,
    ///   2 hours in `Antarctica/Troll`, a full day in `Pacific/Apia`).
    ///
    /// Returns `None` when subtracting the zone's offset would overflow chrono's range.
    pub fn try_moment_of(self, local: NaiveDateTime) -> Option<DateTime<Utc>> {
        let local_seconds = local.and_utc().timestamp();
        let wall = jiff::tz::Offset::UTC.to_datetime(timestamp(local_seconds));
        let offset = match self.rules().to_ambiguous_timestamp(wall).offset() {
            AmbiguousOffset::Unambiguous { offset } => offset,
            AmbiguousOffset::Gap { before, .. } | AmbiguousOffset::Fold { before, .. } => before,
        };
        local
            .checked_sub_offset(fixed_offset(offset))
            .map(|utc| DateTime::<Utc>::from_naive_utc_and_offset(utc, Utc))
    }

    /// [`Tz::try_moment_of`], clamping past chrono's limits to [`DateTime::<Utc>::MIN_UTC`] or
    /// [`DateTime::<Utc>::MAX_UTC`].
    pub fn moment_of(self, local: NaiveDateTime) -> DateTime<Utc> {
        self.try_moment_of(local).unwrap_or_else(|| {
            if local.and_utc().timestamp() < 0 {
                DateTime::<Utc>::MIN_UTC
            } else {
                DateTime::<Utc>::MAX_UTC
            }
        })
    }
}

impl Default for Tz {
    /// [`Tz::UTC`], as chrono-tz's.
    fn default() -> Tz {
        Tz::UTC
    }
}

impl fmt::Display for Tz {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl fmt::Debug for Tz {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Tz {
    type Err = ParseError;

    /// The zone `name` names, in any case, with `_` for `/` and with white space around it:
    /// "America/New_York", " america/new_york" and "US/Eastern" are zones. The API keeps a zone as
    /// it was sent, so the stored ones are spelled in every way.
    fn from_str(name: &str) -> Result<Tz, ParseError> {
        let zones = &DATABASE.by_name;
        zones.get(&key_of(name)).copied().ok_or(ParseError(()))
    }
}

/// What a zone is looked up by (moment-timezone's `normalizeName`, padding aside).
fn key_of(name: &str) -> String {
    name.trim().to_lowercase().replace('/', "_")
}

/// Names the database had once, each with the name of the zone it was: the Dashboard offered them,
/// and still shows them as that zone.
const FORMER_NAMES: &[(&str, &str)] = &[("US/Pacific-New", "America/Los_Angeles")];

/// A name that is no zone of the database.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseError(());

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("failed to parse timezone")
    }
}

impl std::error::Error for ParseError {}

/// The offset from UTC a zone is at, at some instant, and the abbreviation it goes by then.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct TzOffset {
    tz: Tz,
    offset: FixedOffset,
    abbreviation: Abbreviation,
    is_daylight: bool,
}

impl TzOffset {
    /// The zone.
    #[cfg(any(test, feature = "testkit"))]
    pub fn tz(&self) -> Tz {
        self.tz
    }

    /// The abbreviation the database gives the zone then ("PDT", "MST", "+0545"), what `%Z`
    /// writes.
    pub fn abbreviation(&self) -> &str {
        self.abbreviation.as_str()
    }

    /// Whether the database marks the time as an exception to the zone's standard time. That is
    /// summer time nearly everywhere; by Irish law it is the winter.
    pub fn is_daylight(&self) -> bool {
        self.is_daylight
    }
}

impl Offset for TzOffset {
    fn fix(&self) -> FixedOffset {
        self.offset
    }
}

impl fmt::Display for TzOffset {
    /// The abbreviation; for an offset the database gives none (never, as of 2026f), the offset
    /// as chrono-tz wrote it then: "+04", "-0330".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let abbreviation = self.abbreviation();
        if !abbreviation.is_empty() {
            return f.write_str(abbreviation);
        }
        let seconds = self.offset.local_minus_utc();
        let sign = if seconds < 0 { '-' } else { '+' };
        let minutes = seconds.unsigned_abs() / 60;
        let (hours, minutes) = (minutes / 60, minutes % 60);
        if minutes == 0 {
            write!(f, "{sign}{hours:02}")
        } else {
            write!(f, "{sign}{hours:02}{minutes:02}")
        }
    }
}

impl fmt::Debug for TzOffset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl TimeZone for Tz {
    type Offset = TzOffset;

    fn from_offset(offset: &TzOffset) -> Tz {
        offset.tz
    }

    /// One offset the day has, as chrono-tz answers it: the one at its first second, else the
    /// one at its last; a day that starts in a fold is read with the earlier offset.
    fn offset_from_local_date(&self, local: &NaiveDate) -> LocalResult<TzOffset> {
        let first = self.offset_from_local_datetime(&local.and_time(NaiveTime::MIN));
        let last_second = local
            .and_hms_opt(23, 59, 59)
            .unwrap_or_else(|| local.and_time(NaiveTime::MIN));
        let last = self.offset_from_local_datetime(&last_second);
        match (first, last) {
            (single @ LocalResult::Single(_), _) | (_, single @ LocalResult::Single(_)) => single,
            (LocalResult::Ambiguous(earlier, _), _) | (_, LocalResult::Ambiguous(earlier, _)) => {
                LocalResult::Single(earlier)
            }
            (LocalResult::None, LocalResult::None) => LocalResult::None,
        }
    }

    /// The offsets `local` is read with on the zone's clock: none in a gap the clocks skip,
    /// two in a fold they repeat (the earlier instant first), else one.
    fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<TzOffset> {
        let local_seconds = local.and_utc().timestamp();
        let wall = jiff::tz::Offset::UTC.to_datetime(timestamp(local_seconds));
        let at = |offset: jiff::tz::Offset| {
            self.offset_at(local_seconds.saturating_sub(i64::from(offset.seconds())))
        };
        match self.rules().to_ambiguous_timestamp(wall).offset() {
            AmbiguousOffset::Unambiguous { offset } => LocalResult::Single(at(offset)),
            AmbiguousOffset::Gap { .. } => LocalResult::None,
            AmbiguousOffset::Fold { before, after } => {
                LocalResult::Ambiguous(at(before), at(after))
            }
        }
    }

    fn offset_from_utc_date(&self, utc: &NaiveDate) -> TzOffset {
        self.offset_from_utc_datetime(&utc.and_time(NaiveTime::MIN))
    }

    fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> TzOffset {
        self.offset_at(utc.and_utc().timestamp())
    }
}

/// The instant `seconds` after the Unix epoch, or the nearest one jiff holds (years -9999 to
/// 9999): a zone's rules are the same out there, so its offset is too.
fn timestamp(seconds: i64) -> Timestamp {
    let held = seconds.clamp(Timestamp::MIN.as_second(), Timestamp::MAX.as_second());
    Timestamp::from_second(held).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// `offset` as chrono holds one. The database's offsets are all within the day chrono takes;
/// one past it would be read as UTC.
fn fixed_offset(offset: jiff::tz::Offset) -> FixedOffset {
    FixedOffset::east_opt(offset.seconds()).unwrap_or_else(|| Utc.fix())
}

/// The longest abbreviation kept. The database's have a handful of characters ("PDT", "ChST",
/// "+0545"); a test checks that every one of them fits.
const ABBREVIATION_CAPACITY: usize = 15;

/// A zone's abbreviation, kept inline so that a [`TzOffset`], and a `DateTime<Tz>`, is `Copy`
/// as chrono-tz's were.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Abbreviation {
    len: u8,
    bytes: [u8; ABBREVIATION_CAPACITY],
}

impl Abbreviation {
    /// `text`, cut to [`ABBREVIATION_CAPACITY`] bytes at a character's edge.
    fn new(text: &str) -> Abbreviation {
        let mut end = text.len().min(ABBREVIATION_CAPACITY);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut bytes = [0; ABBREVIATION_CAPACITY];
        if let (Some(to), Some(from)) = (bytes.get_mut(..end), text.as_bytes().get(..end)) {
            to.copy_from_slice(from);
        }
        Abbreviation {
            len: u8::try_from(end).unwrap_or(0),
            bytes,
        }
    }

    fn as_str(&self) -> &str {
        let bytes = self.bytes.get(..usize::from(self.len)).unwrap_or_default();
        std::str::from_utf8(bytes).unwrap_or_default()
    }
}

/// One zone: the name it is found by and its rules.
struct Zone {
    name: &'static str,
    rules: jiff::tz::TimeZone,
}

/// Every zone, [`Tz::UTC`] first, each found by its name ([`key_of`]).
struct Database {
    zones: Vec<Zone>,
    by_name: HashMap<String, Tz>,
    variants: Vec<Tz>,
}

/// The zones, read from the bundled copy the first time one is used.
static DATABASE: LazyLock<Database> = LazyLock::new(Database::load);

impl Database {
    /// Every zone of the bundled copy but [`FACTORY`]. A zone whose data jiff could not read
    /// (none, as a test checks) is left out, so its name is no zone.
    fn load() -> Database {
        let mut zones = vec![Zone {
            name: "UTC",
            rules: jiff::tz::TimeZone::UTC,
        }];
        for name in jiff_tzdb::available() {
            if name == "UTC" || name == FACTORY {
                continue;
            }
            let Some((name, data)) = jiff_tzdb::get(name) else {
                continue;
            };
            if let Ok(rules) = jiff::tz::TimeZone::tzif(name, data) {
                zones.push(Zone { name, rules });
            }
        }
        let mut by_name: HashMap<String, Tz> = zones
            .iter()
            .enumerate()
            .filter_map(|(index, zone)| Some((key_of(zone.name), Tz(u16::try_from(index).ok()?))))
            .collect();
        for (former, name) in FORMER_NAMES {
            if let Some(zone) = by_name.get(&key_of(name)).copied() {
                by_name.entry(key_of(former)).or_insert(zone);
            }
        }
        let variants = jiff_tzdb::available()
            .filter_map(|name| by_name.get(&key_of(name)).copied())
            .collect();
        Database {
            zones,
            by_name,
            variants,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn every_zone_of_the_bundled_copy_is_read_but_factory() {
        let bundled: Vec<&str> = jiff_tzdb::available()
            .filter(|name| *name != FACTORY)
            .collect();
        let read: Vec<&str> = TZ_VARIANTS.iter().map(|zone| zone.name()).collect();
        assert_eq!(read, bundled);
        assert_eq!(DATABASE.zones.len(), bundled.len());
        assert_eq!(DATABASE.zones.first().map(|zone| zone.name), Some("UTC"));
    }

    #[test]
    fn every_abbreviation_the_database_gives_is_kept_whole() -> TestResult {
        // Every clock change of every zone, from its first to 2100, then its rules repeat.
        let end = Timestamp::from_second(4_102_444_800)?;
        let mut seen = 0;
        for zone in &DATABASE.zones {
            for change in zone
                .rules
                .following(Timestamp::MIN)
                .take_while(|change| change.timestamp() < end)
            {
                let abbreviation = change.abbreviation();
                assert!(
                    !abbreviation.is_empty(),
                    "{} at {}",
                    zone.name,
                    change.timestamp()
                );
                assert_eq!(
                    Abbreviation::new(abbreviation).as_str(),
                    abbreviation,
                    "{} at {}",
                    zone.name,
                    change.timestamp()
                );
                seen += 1;
            }
        }
        assert!(seen > 50_000, "{seen} clock changes");
        Ok(())
    }

    #[test]
    fn an_abbreviation_too_long_is_cut_at_a_character_s_edge() {
        assert_eq!(
            Abbreviation::new("ABCDEFGHIJKLMNOPQRSTUVWXYZ").as_str(),
            "ABCDEFGHIJKLMNO"
        );
        // Two bytes each: the eighth would end past the fifteenth byte.
        assert_eq!(Abbreviation::new("ÉÉÉÉÉÉÉÉ").as_str(), "ÉÉÉÉÉÉÉ");
        assert_eq!(Abbreviation::new("").as_str(), "");
    }

    #[test]
    fn an_offset_without_an_abbreviation_is_written_as_chrono_tz_wrote_it() -> TestResult {
        let written = |seconds: i32| -> Result<String, Box<dyn std::error::Error>> {
            let offset = TzOffset {
                tz: Tz::UTC,
                offset: FixedOffset::east_opt(seconds).ok_or("no such offset")?,
                abbreviation: Abbreviation::new(""),
                is_daylight: false,
            };
            Ok(offset.to_string())
        };
        assert_eq!(written(4 * 3600)?, "+04");
        assert_eq!(written(5 * 3600 + 1800)?, "+0530");
        assert_eq!(written(-(3 * 3600 + 1800))?, "-0330");
        assert_eq!(written(0)?, "+00");
        Ok(())
    }

    #[test]
    fn instants_and_offsets_past_what_jiff_or_chrono_hold_are_kept_to_them() {
        assert_eq!(timestamp(i64::MAX).as_second(), Timestamp::MAX.as_second());
        assert_eq!(timestamp(i64::MIN), Timestamp::MIN);
        assert_eq!(timestamp(0), Timestamp::UNIX_EPOCH);
        // jiff holds offsets up to 25:59:59, chrono to 23:59:59.
        assert_eq!(fixed_offset(jiff::tz::Offset::MAX), Utc.fix());
        assert_eq!(fixed_offset(jiff::tz::Offset::UTC), Utc.fix());
    }

    #[test]
    fn a_tz_outside_the_database_reads_as_utc() {
        let unknown = Tz(u16::MAX);
        assert_eq!(unknown.name(), "UTC");
        let offset = unknown.offset_at(1_800_000_000);
        assert_eq!((offset.fix(), offset.abbreviation()), (Utc.fix(), "UTC"));
    }

    #[test]
    fn skipped_calendar_day_and_display_helpers() -> TestResult {
        // Samoa skipped 2011-12-30 entirely when jumping across the International Date Line.
        let apia: Tz = "Pacific/Apia".parse()?;
        let skipped = NaiveDate::from_ymd_opt(2011, 12, 30).ok_or("valid date")?;
        assert_eq!(apia.offset_from_local_date(&skipped), LocalResult::None);

        // Normal day + UTC date + Default / Display / Debug / ParseError formatting.
        let regular = NaiveDate::from_ymd_opt(2026, 7, 1).ok_or("valid date")?;
        let offset = apia.offset_from_utc_date(&regular);
        assert_eq!(Tz::from_offset(&offset), apia);
        assert_eq!(offset.tz(), apia);
        assert_eq!(Tz::default(), Tz::UTC);
        assert_eq!(format!("{apia}"), "Pacific/Apia");
        assert_eq!(format!("{apia:?}"), "Pacific/Apia");
        assert_eq!(format!("{offset:?}"), format!("{offset}"));
        let err = "No/Such_Zone".parse::<Tz>().err().ok_or("expected err")?;
        assert_eq!(err.to_string(), "failed to parse timezone");
        Ok(())
    }

    #[test]
    fn moment_of_resolves_gaps_by_exact_jump_and_folds_to_earlier() -> TestResult {
        let dt = |y, m, d, h, min| -> Result<NaiveDateTime, Box<dyn std::error::Error>> {
            Ok(NaiveDate::from_ymd_opt(y, m, d)
                .ok_or("date")?
                .and_hms_opt(h, min, 0)
                .ok_or("time")?)
        };

        // Australia/Lord_Howe jumps forward by 30 minutes at 2027-10-03 02:00 (+10:30 -> +11:00).
        // 02:15 local moves by 30 minutes to 02:45 +11:00 (2027-10-02T15:45:00Z).
        let lord_howe: Tz = "Australia/Lord_Howe".parse()?;
        let lh = lord_howe.moment_of(dt(2027, 10, 3, 2, 15)?);
        assert_eq!(lh.to_rfc3339(), "2027-10-02T15:45:00+00:00");
        assert_eq!(
            lh.with_timezone(&lord_howe)
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            "2027-10-03 02:45"
        );

        // Antarctica/Troll jumps forward by 2 hours at 2026-03-29 01:00 (+00:00 -> +02:00).
        // 01:30 local moves by 2 hours to 03:30 +02:00 (2026-03-29T01:30:00Z).
        let troll: Tz = "Antarctica/Troll".parse()?;
        let tr = troll.moment_of(dt(2026, 3, 29, 1, 30)?);
        assert_eq!(tr.to_rfc3339(), "2026-03-29T01:30:00+00:00");
        assert_eq!(
            tr.with_timezone(&troll)
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            "2026-03-29 03:30"
        );

        // Pacific/Apia skipped the entire day 2011-12-30 (-10:00 -> +14:00, a 24-hour jump).
        let apia: Tz = "Pacific/Apia".parse()?;
        let ap = apia.moment_of(dt(2011, 12, 30, 2, 15)?);
        assert_eq!(ap.to_rfc3339(), "2011-12-30T12:15:00+00:00");
        assert_eq!(
            ap.with_timezone(&apia).format("%Y-%m-%d %H:%M").to_string(),
            "2011-12-31 02:15"
        );

        // America/New_York: 1-hour spring gap and repeated fall-back hour (earlier occurrence).
        let ny: Tz = "America/New_York".parse()?;
        let spring = ny.moment_of(dt(2026, 3, 8, 2, 30)?);
        assert_eq!(spring.to_rfc3339(), "2026-03-08T07:30:00+00:00");
        let fall = ny.moment_of(dt(2026, 11, 1, 1, 30)?);
        assert_eq!(fall.to_rfc3339(), "2026-11-01T05:30:00+00:00");

        // Sub-second precision is preserved.
        let with_ms = NaiveDate::from_ymd_opt(2027, 10, 3)
            .ok_or("date")?
            .and_hms_milli_opt(2, 15, 0, 456)
            .ok_or("time")?;
        assert_eq!(lord_howe.moment_of(with_ms).timestamp_subsec_millis(), 456);

        // Overflow past chrono's range returns None from try_moment_of and clamps in moment_of.
        let la: Tz = "America/Los_Angeles".parse()?;
        assert_eq!(la.try_moment_of(NaiveDateTime::MAX), None);
        assert_eq!(la.moment_of(NaiveDateTime::MAX), DateTime::<Utc>::MAX_UTC);
        let tokyo: Tz = "Asia/Tokyo".parse()?;
        assert_eq!(tokyo.try_moment_of(NaiveDateTime::MIN), None);
        assert_eq!(
            tokyo.moment_of(NaiveDateTime::MIN),
            DateTime::<Utc>::MIN_UTC
        );
        Ok(())
    }
}
