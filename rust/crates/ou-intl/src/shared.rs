//! What is the same for all languages: the regions' habits, the rules of plurals, the families of
//! time zones, the names that stand for others.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::data::inflate;

type Names = HashMap<String, String>;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Shared {
    /// The languages that are another one's name: "zh_TW" is "zh_Hant_TW".
    pub(crate) aliases: Names,
    /// The language each falls back to, where that is not the one named by leaving out its last
    /// part: "en_AU" to "en_001".
    pub(crate) parents: Names,
    /// The languages the services of `Intl` know, by the services' names ("*" is all of them).
    supported: Names,
    pub(crate) canonical: Canonical,
    /// The hours each region writes, the ones it prefers first: "h h hB H".
    pub(crate) hours: Names,
    /// Each region's first day of the week (1 is Sunday), the days its first week needs, and the
    /// first and the last day of its weekend.
    pub(crate) weeks: HashMap<String, Vec<u32>>,
    /// The calendars each region uses, the usual one first.
    pub(crate) calendars: HashMap<String, Vec<String>>,
    /// When each era of a calendar began.
    pub(crate) eras: HashMap<String, HashMap<String, Era>>,
    pub(crate) months: Months,
    pub(crate) currency_digits: HashMap<String, usize>,
    /// The ten digits of each numbering system.
    pub(crate) digits: Names,
    pub(crate) plurals: Plurals,
    pub(crate) day_periods: DayPeriods,
    pub(crate) zones: Zones,
    /// The orders of `Intl.Collator` besides each language's usual one: "emoji eor phonebk".
    pub(crate) collations: Names,
    /// The scripts that are written from right to left.
    pub(crate) right_to_left: String,
    /// What `Intl.supportedValuesOf` answers.
    pub(crate) values: Names,
}

/// The names that were replaced, by kind.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Canonical {
    pub(crate) languages: Names,
    pub(crate) scripts: Names,
    pub(crate) subdivisions: Names,
    pub(crate) territories: Names,
    pub(crate) variants: Names,
    /// Of a keyword's values: "ca" has "islamicc" for "islamic-civil".
    pub(crate) types: HashMap<String, Names>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Era {
    pub(crate) start: Option<Vec<i64>>,
}

/// What is not computed of the calendars, see `Scripts/I18n/LunarMonths.js`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Months {
    pub(crate) chinese: MonthTable,
    pub(crate) dangi: MonthTable,
    pub(crate) islamic: MonthTable,
    #[serde(rename = "islamic-umalqura")]
    pub(crate) umalqura: MonthTable,
    /// The Persian years without the leap day that the rule of 33 years gives them.
    pub(crate) persian_exceptions: Vec<i64>,
}

/// The lengths of a calendar's months.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct MonthTable {
    /// The first year, and the day it began, counted from 1970-01-01.
    pub(crate) year: i64,
    pub(crate) day: i64,
    /// Of each year: bit n is set where its month n has 30 days, not 29; the bits from 13 on
    /// are the number of the month that is repeated.
    pub(crate) years: Vec<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Plurals {
    pub(crate) cardinals: Names,
    pub(crate) ordinals: Names,
    /// Each set's categories with the condition of each: "one" when "i = 1 and v = 0".
    pub(crate) rules: HashMap<String, Names>,
    pub(crate) ranges: Names,
    /// Of each set: the category of "1–2" by that of 1 and that of 2.
    pub(crate) range_rules: HashMap<String, Vec<Vec<String>>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct DayPeriods {
    pub(crate) locales: Names,
    pub(crate) rules: HashMap<String, HashMap<String, DayPeriod>>,
}

/// The hours of a part of the day, such as "in the morning": "06:00" to "12:00".
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct DayPeriod {
    pub(crate) at: Option<String>,
    pub(crate) from: Option<String>,
    pub(crate) before: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Zones {
    /// The name CLDR knows a zone by: "Asia/Calcutta" for "Asia/Kolkata".
    pub(crate) aliases: Names,
    pub(crate) regions: Names,
    /// The zone that stands for a country of several.
    pub(crate) primary: Names,
    /// The families a zone was in, each with the seconds since 1970 from and until when.
    pub(crate) families: HashMap<String, Vec<Membership>>,
    /// A family's zone in each region; "001" is the one it is named for.
    pub(crate) members: HashMap<String, Names>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum Membership {
    Between(String, i64, i64),
    Always((String,)),
}

/// See [`Shared`].
pub(crate) fn shared() -> &'static Shared {
    static SHARED: LazyLock<Shared> = LazyLock::new(|| {
        serde_json::from_str(&inflate(include_bytes!("../data/shared.json.br"))).unwrap_or_default()
    });
    &SHARED
}

/// Whether the service `Intl.<service>` knows the language `tag`.
pub(crate) fn is_supported(service: &str, tag: &str) -> bool {
    type Known = HashMap<&'static str, &'static str>;
    static KNOWN: LazyLock<Known> = LazyLock::new(|| {
        shared()
            .supported
            .iter()
            .flat_map(|(services, tags)| tags.split(' ').map(move |tag| (tag, services.as_str())))
            .collect()
    });
    KNOWN
        .get(tag)
        .is_some_and(|by| *by == "*" || by.split(' ').any(|name| name == service))
}
