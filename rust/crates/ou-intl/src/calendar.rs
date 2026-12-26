//! The calendars: which year, month and day of each a day is.

use crate::shared::{shared, MonthTable};

/// The day 1970-01-01, counted as astronomers do.
const EPOCH_JULIAN_DAY: i64 = 2_440_588;

/// The day the Gregorian calendar began (1582-10-15), counted from 1970-01-01.
const GREGORIAN_SINCE: i64 = -141_427;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Calendar {
    Gregorian,
    Iso8601,
    Buddhist,
    Japanese,
    Roc,
    Chinese,
    Dangi,
    Coptic,
    Ethiopic,
    /// The Ethiopic calendar with the years counted from the creation.
    EthiopicAmeteAlem,
    Hebrew,
    Indian,
    Islamic,
    IslamicCivil,
    IslamicRgsa,
    IslamicTabular,
    IslamicUmalqura,
    Persian,
}

/// The calendars by the name a script gives them, with the name of their data.
const NAMES: [(Calendar, &str, &str); 18] = [
    (Calendar::Gregorian, "gregory", "gregorian"),
    (Calendar::Iso8601, "iso8601", "iso8601"),
    (Calendar::Buddhist, "buddhist", "buddhist"),
    (Calendar::Japanese, "japanese", "japanese"),
    (Calendar::Roc, "roc", "roc"),
    (Calendar::Chinese, "chinese", "chinese"),
    (Calendar::Dangi, "dangi", "dangi"),
    (Calendar::Coptic, "coptic", "coptic"),
    (Calendar::Ethiopic, "ethiopic", "ethiopic"),
    (
        Calendar::EthiopicAmeteAlem,
        "ethioaa",
        "ethiopic-amete-alem",
    ),
    (Calendar::Hebrew, "hebrew", "hebrew"),
    (Calendar::Indian, "indian", "indian"),
    (Calendar::Islamic, "islamic", "islamic"),
    (Calendar::IslamicCivil, "islamic-civil", "islamic-civil"),
    (Calendar::IslamicRgsa, "islamic-rgsa", "islamic-rgsa"),
    (Calendar::IslamicTabular, "islamic-tbla", "islamic-tbla"),
    (
        Calendar::IslamicUmalqura,
        "islamic-umalqura",
        "islamic-umalqura",
    ),
    (Calendar::Persian, "persian", "persian"),
];

/// A day of a calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Day {
    /// The number of the era's name.
    pub(crate) era: usize,
    /// The year of the era.
    pub(crate) year: i64,
    /// From 0 on.
    pub(crate) month: usize,
    /// Whether the month is a repeated one, of the Chinese and the Korean calendar.
    pub(crate) is_repeated_month: bool,
    pub(crate) day: u32,
    /// From 0 (Sunday) to 6.
    pub(crate) weekday: usize,
}

impl Calendar {
    /// The calendar a script names, or a language's data does.
    pub(crate) fn named(name: &str) -> Option<Calendar> {
        NAMES
            .iter()
            .find(|(_, by_scripts, by_data)| *by_scripts == name || *by_data == name)
            .map(|(calendar, _, _)| *calendar)
    }

    pub(crate) fn name(self) -> &'static str {
        self.names().0
    }

    /// The name its patterns and months stand under.
    pub(crate) fn data_name(self) -> &'static str {
        self.names().1
    }

    fn names(self) -> (&'static str, &'static str) {
        NAMES
            .iter()
            .find(|(calendar, _, _)| *calendar == self)
            .map_or(("gregory", "gregorian"), |(_, by_scripts, by_data)| {
                (by_scripts, by_data)
            })
    }

    pub(crate) fn is_chinese(self) -> bool {
        matches!(self, Calendar::Chinese | Calendar::Dangi)
    }

    /// The day `days` after 1970-01-01; `None` where the calendar is not known that far.
    pub(crate) fn day(self, days: i64) -> Option<Day> {
        let day = |era: usize, year: i64, month: i64, day: i64| Day {
            era,
            year,
            month: usize::try_from(month).unwrap_or_default(),
            is_repeated_month: false,
            day: u32::try_from(day).unwrap_or_default(),
            weekday: usize::try_from((days + 4).rem_euclid(7)).unwrap_or_default(),
        };
        Some(match self {
            Calendar::Gregorian | Calendar::Iso8601 => {
                let (year, month, date) = gregorian(days);
                match year {
                    1.. => day(1, year, month, date),
                    _ => day(0, 1 - year, month, date),
                }
            }
            Calendar::Buddhist => {
                let (year, month, date) = with_julian(days);
                day(0, year + 543, month, date)
            }
            Calendar::Roc => {
                let (year, month, date) = with_julian(days);
                match year - 1911 {
                    year @ 1.. => day(1, year, month, date),
                    year => day(0, 1 - year, month, date),
                }
            }
            Calendar::Japanese => {
                let (year, month, date) = with_julian(days);
                let (era, first_year) = japanese_era(year, month + 1, date);
                day(era, year - first_year + 1, month, date)
            }
            Calendar::Coptic => {
                let (year, month, date) = coptic(days, 1_824_665);
                match year {
                    1.. => day(1, year, month, date),
                    _ => day(0, 1 - year, month, date),
                }
            }
            Calendar::Ethiopic => {
                let (year, month, date) = coptic(days, 1_723_856);
                match year {
                    1.. => day(1, year, month, date),
                    _ => day(0, year + 5500, month, date),
                }
            }
            Calendar::EthiopicAmeteAlem => {
                let (year, month, date) = coptic(days, 1_723_856);
                day(0, year + 5500, month, date)
            }
            Calendar::Hebrew => {
                let (year, month, date) = hebrew(days);
                day(0, year, month, date)
            }
            Calendar::Indian => {
                let (year, month, date) = indian(days);
                day(0, year, month, date)
            }
            Calendar::Persian => {
                let (year, month, date) = persian(days);
                day(0, year, month, date)
            }
            Calendar::IslamicCivil => {
                let (year, month, date) = islamic(days, 1_948_440);
                day(0, year, month, date)
            }
            Calendar::IslamicTabular => {
                let (year, month, date) = islamic(days, 1_948_439);
                day(0, year, month, date)
            }
            Calendar::IslamicUmalqura => {
                let (year, month, date) = by_table(&shared().months.umalqura, days).map_or_else(
                    || islamic(days, 1_948_440),
                    |found| (found.year, found.month, found.day),
                );
                day(0, year, month, date)
            }
            Calendar::Islamic | Calendar::IslamicRgsa => {
                let found = by_table(&shared().months.islamic, days)?;
                day(0, found.year, found.month, found.day)
            }
            Calendar::Chinese | Calendar::Dangi => {
                let table = if self == Calendar::Chinese {
                    &shared().months.chinese
                } else {
                    &shared().months.dangi
                };
                let found = by_table(table, days)?;
                Day {
                    is_repeated_month: found.is_repeated,
                    ..day(0, found.year, found.month, found.day)
                }
            }
        })
    }
}

/// Year, month from 0 on and day.
type Date = (i64, i64, i64);

pub(crate) fn gregorian(days: i64) -> Date {
    // Years that begin in March, in rounds of 400 (Howard Hinnant's `civil_from_days`).
    let days = days + 719_468;
    let round = days.div_euclid(146_097);
    let of_round = days.rem_euclid(146_097);
    let year = (of_round - of_round / 1460 + of_round / 36_524 - of_round / 146_096) / 365;
    let of_year = of_round - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let (year, month) = if month < 10 {
        (year, month + 2)
    } else {
        (year + 1, month - 10)
    };
    (year + round * 400, month, day)
}

fn days_of_gregorian(year: i64, month: i64, day: i64) -> i64 {
    let (year, month) = if month < 2 {
        (year - 1, month + 10)
    } else {
        (year, month - 2)
    };
    let round = year.div_euclid(400);
    let of_round = year.rem_euclid(400);
    let of_year = (153 * month + 2) / 5 + day - 1;
    round * 146_097 + of_round * 365 + of_round / 4 - of_round / 100 + of_year - 719_468
}

/// The Gregorian calendar since it began, before that the Julian one.
fn with_julian(days: i64) -> Date {
    if days >= GREGORIAN_SINCE {
        return gregorian(days);
    }
    // Years that begin in March, in rounds of four.
    let days = days + 719_470;
    let round = days.div_euclid(1461);
    let of_round = days.rem_euclid(1461);
    let year = (of_round - of_round / 1460) / 365;
    let of_year = of_round - 365 * year;
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let (year, month) = if month < 10 {
        (year, month + 2)
    } else {
        (year + 1, month - 10)
    };
    (year + round * 4, month, day)
}

/// The number of the era a day is in, and the year that was its first.
fn japanese_era(year: i64, month: i64, day: i64) -> (usize, i64) {
    let mut found = (0, 645);
    let Some(eras) = shared().eras.get("japanese") else {
        return found;
    };
    for (number, era) in eras {
        let (Ok(number), Some([first_year, first_month, first_day])) =
            (number.parse::<usize>(), era.start.as_deref())
        else {
            continue;
        };
        if number > found.0 && (*first_year, *first_month, *first_day) <= (year, month, day) {
            found = (number, *first_year);
        }
    }
    found
}

fn coptic(days: i64, epoch: i64) -> Date {
    let days = days + EPOCH_JULIAN_DAY - epoch;
    let (rounds, rest) = (days.div_euclid(1461), days.rem_euclid(1461));
    let year = 4 * rounds + rest / 365 - rest / 1460;
    let of_year = if rest == 1460 { 365 } else { rest % 365 };
    (year, of_year / 30, of_year % 30 + 1)
}

/// The day the Hebrew year begins, from the day of the first one.
fn hebrew_new_year(year: i64) -> i64 {
    let elapsed = |year: i64| {
        let months = (235 * year - 234).div_euclid(19);
        let parts = 12_084 + 13_753 * months;
        let day = 29 * months + parts.div_euclid(25_920);
        if (3 * (day + 1)).rem_euclid(7) < 3 {
            day + 1
        } else {
            day
        }
    };
    let (before, this, after) = (elapsed(year - 1), elapsed(year), elapsed(year + 1));
    if after - this == 356 {
        this + 2
    } else if this - before == 382 {
        this + 1
    } else {
        this
    }
}

pub(crate) fn is_hebrew_leap_year(year: i64) -> bool {
    (7 * year + 1).rem_euclid(19) < 7
}

/// The month Adar is number 6; number 5 is Adar I, which only a leap year has.
fn hebrew(days: i64) -> Date {
    let days = days + 2_092_590;
    let mut year = (days * 98_496).div_euclid(35_975_351) + 1;
    while hebrew_new_year(year) > days {
        year -= 1;
    }
    while hebrew_new_year(year + 1) <= days {
        year += 1;
    }
    let start = hebrew_new_year(year);
    let length = hebrew_new_year(year + 1) - start;
    let heshvan = if length % 10 == 5 { 30 } else { 29 };
    let kislev = if length % 10 == 3 { 29 } else { 30 };
    let adar_1 = if is_hebrew_leap_year(year) { 30 } else { 0 };
    let mut rest = days - start;
    let mut found = 0;
    for length in [
        30, heshvan, kislev, 29, 30, adar_1, 29, 30, 29, 30, 29, 30, 29,
    ] {
        if rest < length {
            break;
        }
        rest -= length;
        found += 1;
    }
    (year, found, rest + 1)
}

fn indian(days: i64) -> Date {
    let (year, _, _) = gregorian(days);
    let is_leap = |year: i64| (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let first_month = |year: i64| if is_leap(year) { 31 } else { 30 };
    let of_year = days - days_of_gregorian(year, 0, 1);
    let (year, first_month, of_year) = if of_year < 80 {
        let first_month = first_month(year - 1);
        (
            year - 79,
            first_month,
            of_year + first_month + 155 + 90 + 10,
        )
    } else {
        (year - 78, first_month(year), of_year - 80)
    };
    if of_year < first_month {
        return (year, 0, of_year + 1);
    }
    let rest = of_year - first_month;
    if rest < 155 {
        (year, rest / 31 + 1, rest % 31 + 1)
    } else {
        ((year), (rest - 155) / 30 + 6, (rest - 155) % 30 + 1)
    }
}

fn persian(days: i64) -> Date {
    let exceptions = &shared().months.persian_exceptions;
    let new_year = |year: i64| {
        let by_rule = 365 * (year - 1) + (8 * year + 21).div_euclid(33);
        if exceptions.contains(&(year - 1)) {
            by_rule - 1
        } else {
            by_rule
        }
    };
    let days = days + EPOCH_JULIAN_DAY - 1_948_320;
    let mut year = (33 * days + 3).div_euclid(12_053) + 1;
    if new_year(year + 1) <= days {
        year += 1;
    }
    let of_year = days - new_year(year);
    if of_year < 216 {
        (year, of_year / 31, of_year % 31 + 1)
    } else {
        (year, (of_year - 6) / 30, (of_year - 6) % 30 + 1)
    }
}

fn islamic(days: i64, epoch: i64) -> Date {
    let days = days + EPOCH_JULIAN_DAY - epoch;
    let year = (30 * days + 10_646).div_euclid(10_631);
    let of_year = days - (354 * (year - 1) + (3 + 11 * year).div_euclid(30));
    // The months have 30 and 29 days in turn.
    let month = ((2 * of_year + 1) / 59).min(11);
    let before = (59 * month + 1) / 2;
    if of_year < before {
        let before = (59 * (month - 1) + 1) / 2;
        return (year, month - 1, of_year - before + 1);
    }
    (year, month, of_year - before + 1)
}

/// A day found in a table of months.
struct Found {
    year: i64,
    month: i64,
    is_repeated: bool,
    day: i64,
}

/// The day by a table that starts at a year's first day; see `Scripts/I18n/LunarMonths.js`.
fn by_table(table: &MonthTable, days: i64) -> Option<Found> {
    let mut rest = days - table.day;
    if rest < 0 {
        return None;
    }
    // No year is shorter than 353 days, so whole years are skipped by their lengths.
    for (index, bits) in table.years.iter().enumerate() {
        let repeated = i64::from(bits >> 13);
        let months = if repeated == 0 { 12 } else { 13 };
        let long = i64::from((bits & 0x1fff).count_ones());
        let length = months * 29 + long;
        if rest >= length {
            rest -= length;
            continue;
        }
        let year = table.year + i64::try_from(index).ok()?;
        for month in 0..months {
            let length = 29 + i64::from(bits >> month & 1);
            if rest < length {
                // The repeated month has the number of the one before it.
                let is_after = repeated != 0 && month >= repeated;
                return Some(Found {
                    year,
                    month: if is_after { month - 1 } else { month },
                    is_repeated: repeated != 0 && month == repeated,
                    day: rest + 1,
                });
            }
            rest -= length;
        }
    }
    None
}
