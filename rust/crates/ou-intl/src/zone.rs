//! Time zones: the clock of each, and what the languages call it
//! (icu4c/source/i18n/tzfmt.cpp, tzgnames.cpp).

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{DateTime, Offset, TimeDelta, Utc};
use ou_tz::Tz;

use crate::data::{Bundles, Topic};
use crate::digits::Digits;
use crate::shared::{shared, Membership};
use crate::value::Error;

/// The seconds within which a change of the clocks tells whether a zone has summer time.
const HALF_A_YEAR: TimeDelta = TimeDelta::days(184);

/// The zones that kept their summer time for good in 2026. The time zone database calls it their
/// new standard time; ICU, and who lives there, their daylight time.
const SUMMER_FOR_GOOD: [&str; 6] = [
    "America/Edmonton",
    "America/Inuvik",
    "America/Rainy_River",
    "America/Vancouver",
    "America/Winnipeg",
    "America/Yellowknife",
];

/// 2026-11-01, when they did not set their clocks back.
const SINCE: i64 = 1_793_491_200;

/// A time zone, or a fixed distance to UTC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Zone {
    /// The name `resolvedOptions` answers.
    pub(crate) name: String,
    /// The name CLDR has its words under; empty for a distance.
    id: String,
    clock: Clock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clock {
    Zone(Tz),
    Offset(i32),
}

/// What a zone's clock shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shown {
    /// Seconds east of UTC.
    offset: i32,
    is_summer: bool,
}

impl Zone {
    /// The zone called `name`, in any case, or a distance such as "+05:30".
    pub(crate) fn named(name: &str) -> Result<Zone, Error> {
        distance(name)
            .or_else(|| place(name))
            .ok_or_else(|| Error::range(format!("Invalid time zone specified: {name}")))
    }

    pub(crate) fn utc() -> Zone {
        Zone {
            name: "UTC".to_string(),
            id: "Etc/UTC".to_string(),
            clock: Clock::Zone(Tz::UTC),
        }
    }

    /// The seconds the zone is ahead of UTC at a time.
    pub(crate) fn offset(&self, milliseconds: i64) -> i64 {
        i64::from(self.shown(instant(milliseconds)).offset)
    }

    fn shown(&self, at: DateTime<Utc>) -> Shown {
        match self.clock {
            Clock::Offset(offset) => Shown {
                offset,
                is_summer: false,
            },
            Clock::Zone(zone) => {
                let offset = at.with_timezone(&zone).offset().to_owned();
                Shown {
                    offset: offset.fix().local_minus_utc(),
                    is_summer: offset.is_daylight()
                        || (at.timestamp() >= SINCE && SUMMER_FOR_GOOD.contains(&self.id.as_str())),
                }
            }
        }
    }

    /// Whether the zone has summer time around `at`.
    fn has_summer_time(&self, at: DateTime<Utc>) -> bool {
        let Clock::Zone(zone) = self.clock else {
            return false;
        };
        let before = zone
            .change_before(at + TimeDelta::seconds(1))
            .is_some_and(|change| {
                at - change < HALF_A_YEAR && self.shown(change - TimeDelta::seconds(1)).is_summer
            });
        before
            || zone
                .change_after(at)
                .is_some_and(|change| change - at < HALF_A_YEAR && self.shown(change).is_summer)
    }
}

fn instant(milliseconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(milliseconds).unwrap_or_default()
}

fn distance(name: &str) -> Option<Zone> {
    let (sign, digits) = match name.as_bytes().first()? {
        b'+' => (1, name.get(1..)?),
        b'-' => (-1, name.get(1..)?),
        _ => return None,
    };
    let (hours, minutes) = match digits.len() {
        2 => (digits, "00"),
        4 => (digits.get(..2)?, digits.get(2..)?),
        5 if digits.get(2..3)? == ":" => (digits.get(..2)?, digits.get(3..)?),
        _ => return None,
    };
    if !(hours.bytes().chain(minutes.bytes())).all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let (hours, minutes) = (hours.parse::<i32>().ok()?, minutes.parse::<i32>().ok()?);
    if hours > 23 || minutes > 59 {
        return None;
    }
    let is_utc = hours == 0 && minutes == 0;
    let shown_sign = if sign < 0 && !is_utc { '-' } else { '+' };
    Some(Zone {
        name: format!("{shown_sign}{hours:02}:{minutes:02}"),
        id: if is_utc { "Etc/GMT" } else { "" }.to_string(),
        clock: Clock::Offset(sign * (hours * 3600 + minutes * 60)),
    })
}

fn place(name: &str) -> Option<Zone> {
    static NAMES: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
        ou_tz::TZ_VARIANTS
            .iter()
            .map(|zone| zone.name())
            .chain(shared().zones.regions.keys().map(String::as_str))
            .chain(shared().zones.aliases.keys().map(String::as_str))
            .filter(|name| *name != "Etc/Unknown")
            .map(|name| (name.to_lowercase(), name))
            .collect()
    });
    let name = *NAMES.get(&name.to_lowercase())?;
    let usual = shared()
        .zones
        .aliases
        .get(name)
        .map_or(name, String::as_str);
    let zone = usual.parse().or_else(|_| name.parse::<Tz>()).ok()?;
    let is_utc = matches!(usual, "UTC" | "Etc/UTC" | "Etc/GMT");
    let id = if matches!(name, "UTC" | "GMT" | "GMT0" | "GMT+0" | "GMT-0" | "Etc/GMT") {
        "Etc/UTC"
    } else {
        usual
    };
    Some(Zone {
        name: if is_utc { "UTC" } else { usual }.to_string(),
        id: id.to_string(),
        clock: Clock::Zone(zone),
    })
}

/// How a zone is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Style {
    /// "Pacific Standard Time", "PST"
    Specific { is_long: bool },
    /// "Pacific Time", "PT"
    Generic { is_long: bool },
    /// "GMT-08:00", "GMT-8"
    Offset { is_long: bool },
}

/// What a language calls the zones.
#[derive(Debug)]
pub(crate) struct ZoneNames {
    zones: Bundles,
    /// The names of countries.
    regions: Option<Bundles>,
    /// Where the language is spoken.
    region: String,
    digits: Digits,
}

impl ZoneNames {
    pub(crate) fn new(locale: &str, region: &str, digits: Digits) -> Result<ZoneNames, Error> {
        Ok(ZoneNames {
            zones: Bundles::open(Topic::Zones, locale)?,
            regions: Bundles::open(Topic::Regions, locale).ok(),
            region: region.to_string(),
            digits,
        })
    }

    pub(crate) fn write(&self, zone: &Zone, milliseconds: i64, style: Style) -> String {
        let at = instant(milliseconds);
        let shown = zone.shown(at);
        let (name, is_long) = match style {
            Style::Specific { is_long } => (self.specific(zone, at, shown, is_long), is_long),
            Style::Generic { is_long } => (self.generic(zone, at, shown, is_long), is_long),
            Style::Offset { is_long } => (None, is_long),
        };
        name.unwrap_or_else(|| self.offset(shown.offset, is_long))
    }

    /// The word `kind` ("ls": long, standard) for the entry `name`.
    fn word(&self, name: &str, kind: &str) -> Option<&str> {
        self.zones
            .text(&format!("{}/{kind}", name.replace('/', ":")))
            // The mark of a language that has none, though the one it falls back to does.
            .filter(|word| !word.contains('\u{2205}'))
    }

    fn of_family(&self, family: &str, kind: &str) -> Option<&str> {
        self.word(&format!("meta:{family}"), kind)
    }

    fn of_zone(&self, id: &str, at: DateTime<Utc>, kind: &str) -> Option<&str> {
        self.word(id, kind)
            .or_else(|| self.of_family(family(id, at)?, kind))
    }

    fn specific(
        &self,
        zone: &Zone,
        at: DateTime<Utc>,
        shown: Shown,
        is_long: bool,
    ) -> Option<String> {
        let kind = match (is_long, shown.is_summer) {
            (true, false) => "ls",
            (true, true) => "ld",
            (false, false) => "ss",
            (false, true) => "sd",
        };
        self.of_zone(&zone.id, at, kind).map(str::to_string)
    }

    fn generic(
        &self,
        zone: &Zone,
        at: DateTime<Utc>,
        shown: Shown,
        is_long: bool,
    ) -> Option<String> {
        self.by_family(zone, at, shown, is_long)
            .or_else(|| self.by_place(&zone.id))
    }

    /// "Pacific Time"
    fn by_family(
        &self,
        zone: &Zone,
        at: DateTime<Utc>,
        shown: Shown,
        is_long: bool,
    ) -> Option<String> {
        let (generic, standard) = if is_long { ("lg", "ls") } else { ("sg", "ss") };
        if let Some(name) = self.word(&zone.id, generic) {
            return Some(name.to_string());
        }
        let family = family(&zone.id, at)?;
        let of_family = self.of_family(family, generic);
        if !shown.is_summer && !zone.has_summer_time(at) {
            let name = self.of_zone(&zone.id, at, standard);
            if let Some(name) = name.filter(|name| {
                of_family.is_none_or(|generic| generic.to_lowercase() != name.to_lowercase())
            }) {
                return Some(name.to_string());
            }
        }
        let name = of_family?;
        let member = family_member(family, &self.region)?;
        if member != zone.id {
            // A zone of the family whose clock differs is named by its place too.
            let theirs = Zone::named(member).ok()?;
            let local = at + TimeDelta::seconds(i64::from(shown.offset));
            let guess = theirs.shown(local - TimeDelta::seconds(i64::from(shown.offset)));
            let same = theirs.shown(local - TimeDelta::seconds(i64::from(guess.offset)));
            if same != shown {
                return Some(self.with_place(&zone.id, family, name));
            }
        }
        Some(name.to_string())
    }

    /// "Pacific Time (Canada)"
    fn with_place(&self, id: &str, family: &str, name: &str) -> String {
        let country = shared()
            .zones
            .regions
            .get(id)
            .filter(|region| *region != "001");
        let place = match country {
            Some(country) if family_member(family, country) == Some(id) => self.country(country),
            _ => self.city(id).unwrap_or_else(|| id.to_string()),
        };
        self.zones
            .text("fallbackFormat")
            .unwrap_or("{1} ({0})")
            .replace("{0}", &place)
            .replace("{1}", name)
    }

    /// "Los Angeles Time"
    fn by_place(&self, id: &str) -> Option<String> {
        let country = shared().zones.regions.get(id)?;
        if country == "001" {
            return None;
        }
        let place = if is_only_zone(id, country) {
            self.country(country)
        } else {
            self.city(id)?
        };
        let pattern = self.zones.text("regionFormat").unwrap_or("{0}");
        Some(pattern.replace("{0}", &place))
    }

    fn country(&self, code: &str) -> String {
        self.regions
            .as_ref()
            .and_then(|regions| regions.entry("Countries", code))
            .unwrap_or(code)
            .to_string()
    }

    fn city(&self, id: &str) -> Option<String> {
        if let Some(city) = self.word(id, "ec") {
            return Some(city.to_string());
        }
        if id.starts_with("Etc/") {
            return None;
        }
        let (_, city) = id.rsplit_once('/')?;
        Some(city.replace('_', " "))
    }

    /// "GMT+5:30", or "GMT+05:30" where it is long.
    pub(crate) fn offset(&self, seconds: i32, is_long: bool) -> String {
        let formats = self.zones.text("hourFormat").unwrap_or("+HH:mm;-HH:mm");
        let (ahead, behind) = formats.split_once(';').unwrap_or((formats, formats));
        let pattern = if seconds < 0 { behind } else { ahead };
        let seconds = i64::from(seconds.unsigned_abs());
        let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
        let hours = self.digits.write(hours, if is_long { 2 } else { 1 });
        let first_hour = pattern.find('H').unwrap_or_default();
        let after_hour = pattern.rfind('H').map_or(0, |at| at + 1);
        let minute = pattern.find("mm").unwrap_or(pattern.len());
        let sign = pattern.get(..first_hour).unwrap_or_default();
        let between = pattern.get(after_hour..minute).unwrap_or_default();
        let mut offset = format!("{sign}{hours}");
        if is_long || minutes != 0 || seconds != 0 {
            offset += between;
            offset += &self.digits.write(minutes, 2);
            if seconds != 0 {
                offset += between;
                offset += &self.digits.write(seconds, 2);
            }
            offset += pattern.get(minute + 2..).unwrap_or_default();
        }
        self.zones
            .text("gmtFormat")
            .unwrap_or("GMT{0}")
            .replace("{0}", &offset)
    }
}

/// The family of zones a zone was in at a time ("America_Pacific").
fn family(id: &str, at: DateTime<Utc>) -> Option<&'static str> {
    /// The last minute of the year 9999, until when a family without an end lasts.
    const END: i64 = 253_402_300_740;
    let at = at.timestamp();
    shared()
        .zones
        .families
        .get(&id.replace('/', ":"))?
        .iter()
        .find_map(|membership| {
            let (name, from, until) = match membership {
                Membership::Always((name,)) => (name, 0, END),
                Membership::Between(name, from, until) => (name, *from, *until),
            };
            (from..until).contains(&at).then_some(name.as_str())
        })
}

/// The zone that stands for a family in a region.
fn family_member(family: &str, region: &str) -> Option<&'static str> {
    let members = shared().zones.members.get(family)?;
    members
        .get(region)
        .or_else(|| members.get("001"))
        .map(String::as_str)
}

/// Whether a country is named for a zone, not the zone's city.
fn is_only_zone(id: &str, country: &str) -> bool {
    static COUNTS: LazyLock<HashMap<&'static str, usize>> = LazyLock::new(|| {
        let zones = &shared().zones;
        let mut counts = HashMap::new();
        for (zone, region) in &zones.regions {
            if !zones.aliases.contains_key(zone) {
                *counts.entry(region.as_str()).or_default() += 1;
            }
        }
        counts
    });
    COUNTS.get(country) == Some(&1)
        || shared()
            .zones
            .primary
            .get(country)
            .is_some_and(|primary| primary == id)
}
