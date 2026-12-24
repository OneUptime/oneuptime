//! `Intl.DateTimeFormat`, and the dates that `toLocaleString` and its kin write.

use std::collections::HashSet;
use std::sync::OnceLock;

use crate::calendar::{is_hebrew_leap_year, Calendar, Day};
use crate::data::{Bundles, Topic};
use crate::date_range::{range_parts, RangePatterns};
use crate::digits::Digits;
use crate::locale::{numbering, requested, resolve, Locale};
use crate::numerals::{chinese_day, hebrew, roman};
use crate::options::Options;
use crate::pattern::{tokens, unquoted, Length, Patterns, Token};
use crate::shared::{shared, DayPeriod};
use crate::value::{joined, parts_value, range_value, text_of, Error, Part, Source, Value};
use crate::zone::{Style, Zone, ZoneNames};

const MILLISECONDS_A_DAY: i64 = 86_400_000;

/// The latest time a `Date` of JavaScript holds, and the earliest with a minus.
const LAST_TIME: f64 = 8.64e15;

/// Which of JavaScript's ways to write a date asks: they differ in what is written where the
/// options name no field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DateMethod {
    /// `new Intl.DateTimeFormat()`
    Format,
    /// `date.toLocaleString()`
    ToLocaleString,
    /// `date.toLocaleDateString()`
    ToLocaleDateString,
    /// `date.toLocaleTimeString()`
    ToLocaleTimeString,
}

impl DateMethod {
    /// The way that `name` ("Date.prototype.toLocaleString") is.
    pub(crate) fn named(name: &str) -> Option<DateMethod> {
        [
            DateMethod::Format,
            DateMethod::ToLocaleString,
            DateMethod::ToLocaleDateString,
            DateMethod::ToLocaleTimeString,
        ]
        .into_iter()
        .find(|method| method.name() == name)
    }

    /// The name V8's errors have for it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            DateMethod::Format => "Intl.DateTimeFormat",
            DateMethod::ToLocaleString => "Date.prototype.toLocaleString",
            DateMethod::ToLocaleDateString => "Date.prototype.toLocaleDateString",
            DateMethod::ToLocaleTimeString => "Date.prototype.toLocaleTimeString",
        }
    }

    fn wants_date(self) -> bool {
        self != DateMethod::ToLocaleTimeString
    }

    fn wants_time(self) -> bool {
        self != DateMethod::ToLocaleDateString
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HourCycle {
    /// 0 to 11
    H11,
    /// 1 to 12
    H12,
    /// 0 to 23
    H23,
    /// 1 to 24
    H24,
}

impl HourCycle {
    const NAMES: [&'static str; 4] = ["h11", "h12", "h23", "h24"];

    fn named(name: &str) -> Option<HourCycle> {
        match name {
            "h11" => Some(HourCycle::H11),
            "h12" => Some(HourCycle::H12),
            "h23" => Some(HourCycle::H23),
            "h24" => Some(HourCycle::H24),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        HourCycle::NAMES[self as usize]
    }

    /// The letter of such an hour in a pattern.
    pub(crate) fn letter(self) -> char {
        ['K', 'h', 'H', 'k'][self as usize]
    }

    fn of_letter(letter: char) -> Option<HourCycle> {
        match letter {
            'K' => Some(HourCycle::H11),
            'h' => Some(HourCycle::H12),
            'H' => Some(HourCycle::H23),
            'k' => Some(HourCycle::H24),
            _ => None,
        }
    }

    /// The cycle a pattern is written in.
    fn of_pattern(pattern: &str) -> Option<HourCycle> {
        tokens(pattern).into_iter().find_map(|token| match token {
            Token::Field(letter, _) => HourCycle::of_letter(letter),
            Token::Literal(_) => None,
        })
    }

    fn has_halves(self) -> bool {
        matches!(self, HourCycle::H11 | HourCycle::H12)
    }
}

/// The options that name a field, with the letter for each and its number by the option's value.
const FIELDS: [(&str, &[(&str, &str)]); 9] = [
    (
        "weekday",
        &[("narrow", "EEEEE"), ("long", "EEEE"), ("short", "EEE")],
    ),
    (
        "era",
        &[("narrow", "GGGGG"), ("long", "GGGG"), ("short", "GGG")],
    ),
    ("year", &[("2-digit", "yy"), ("numeric", "y")]),
    (
        "month",
        &[
            ("narrow", "MMMMM"),
            ("long", "MMMM"),
            ("short", "MMM"),
            ("2-digit", "MM"),
            ("numeric", "M"),
        ],
    ),
    ("day", &[("2-digit", "dd"), ("numeric", "d")]),
    (
        "dayPeriod",
        &[("narrow", "BBBBB"), ("long", "BBBB"), ("short", "B")],
    ),
    ("hour", &[("2-digit", "jj"), ("numeric", "j")]),
    ("minute", &[("2-digit", "mm"), ("numeric", "m")]),
    ("second", &[("2-digit", "ss"), ("numeric", "s")]),
];

const ZONE_NAMES: [(&str, &str); 6] = [
    ("long", "zzzz"),
    ("short", "z"),
    ("longOffset", "OOOO"),
    ("shortOffset", "O"),
    ("longGeneric", "vvvv"),
    ("shortGeneric", "v"),
];

/// Numbers that a pattern asks to be written in another way than with digits.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Numerals {
    /// The field they are for; none for the whole date.
    letter: Option<char>,
    system: String,
}

/// `Intl.DateTimeFormat`
#[derive(Debug)]
pub(crate) struct DateTimeFormat {
    locale: Locale,
    /// The language of the data: "de_AT".
    pub(crate) data_name: String,
    region: String,
    pub(crate) calendar: Calendar,
    numbering: String,
    pub(crate) zone: Zone,
    pub(crate) hour_cycle: Option<HourCycle>,
    pub(crate) pattern: String,
    date_style: Option<&'static str>,
    time_style: Option<&'static str>,
    numerals: Option<Numerals>,
    pub(crate) patterns: Patterns,
    /// How a date and the range of its times are joined.
    pub(crate) date_and_time: String,
    ranges: OnceLock<RangePatterns>,
    words: Words,
}

/// What a language calls the parts of a date.
#[derive(Debug)]
struct Words {
    dates: Bundles,
    zones: ZoneNames,
    digits: Digits,
    /// The hours of each part of the day, by its name.
    day_periods: Vec<(&'static str, &'static DayPeriod)>,
    /// Whether the first year of a Japanese era is "元" where the year's sign follows it.
    has_first_year_name: bool,
}

/// What else a pattern shows, where a field depends on it.
#[derive(Debug, Clone, Copy)]
struct Surroundings {
    is_exact_hour: bool,
    has_first_year_name: bool,
}

impl DateTimeFormat {
    pub(crate) fn new(
        method: DateMethod,
        locales: &Value,
        options: &Value,
    ) -> Result<DateTimeFormat, Error> {
        let requested = requested(locales)?;
        let options = Options::required(method.name(), options)?;
        options.check_matcher()?;
        let calendar = options.key_type("calendar")?;
        let asked_numbering = options.key_type("numberingSystem")?;
        let hour12 = options.bool("hour12");
        let hour_cycle = options
            .one_of("hourCycle", &HourCycle::NAMES)?
            .and_then(HourCycle::named);
        let zone = match options.text("timeZone") {
            Some(name) => Zone::named(&name)?,
            None => Zone::utc(),
        };

        let mut locale = resolve("DateTimeFormat", &requested);
        let settings = std::mem::take(&mut locale.keywords);
        let setting = |key: &str| {
            settings
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };
        let data_name = locale.data_name();
        let region = locale.region_of_habits();

        // What a setting of the tag says counts where no option says otherwise.
        let asked = setting("ca").filter(|name| Calendar::named(name).is_some());
        let calendar = calendar.filter(|name| Calendar::named(name).is_some());
        if let Some(asked) = asked.filter(|asked| calendar.as_deref().is_none_or(|c| c == *asked)) {
            locale.set_keyword("ca", asked);
        }
        let calendar = calendar
            .as_deref()
            .or(asked)
            .and_then(Calendar::named)
            .unwrap_or_else(|| usual_calendar(&region));

        let numbers = Bundles::open(Topic::Numbers, &data_name)?;
        let numbering = numbering(asked_numbering, &settings, &mut locale, &numbers);

        let usual_hour = usual_hour(&locale.language, &region);
        let asked = setting("hc").and_then(HourCycle::named);
        let of_tag = asked.filter(|asked| {
            hour12.is_none() && hour_cycle.is_none_or(|hour_cycle| hour_cycle == *asked)
        });
        if let Some(of_tag) = of_tag {
            locale.set_keyword("hc", of_tag.name());
        }
        let usual_cycle = HourCycle::of_letter(usual_hour).unwrap_or(HourCycle::H23);
        let wanted_cycle = match hour12 {
            Some(true) if usual_cycle.has_halves() => usual_cycle,
            Some(true) if locale.region.as_deref() == Some("JP") => HourCycle::H11,
            Some(true) => HourCycle::H12,
            Some(false) => HourCycle::H23,
            None => hour_cycle.or(asked).unwrap_or(usual_cycle),
        };

        let symbols = format!("{numbering}/symbols");
        let digits = Digits::new(
            &numbering,
            numbers.entry(&symbols, "minusSign").unwrap_or("-"),
        );
        let decimal = numbers.entry(&symbols, "decimal").unwrap_or(".");
        let dates = Bundles::open(Topic::Dates, &data_name)?;
        let fields = Bundles::open(Topic::Fields, &data_name)?;
        let patterns = Patterns::new(&dates, &fields, calendar.data_name(), usual_hour, decimal);

        let choice = Choice::read(method, &options)?;
        let mut numerals = None;
        let pattern = match &choice {
            Choice::Fields { skeleton, has_hour } => {
                let letter = wanted_cycle.letter().to_string();
                let best = patterns.best(&skeleton.replace('j', &letter));
                // Hours nobody asked for by name stay as the language counts them, though an
                // option says 12 or 24.
                if *has_hour || of_tag.is_some() {
                    with_hour_cycle(&best, wanted_cycle)
                } else {
                    best
                }
            }
            Choice::Styles { date, time } => {
                let pattern = style_pattern(&patterns, *date, *time);
                let cycle = HourCycle::of_pattern(&pattern);
                if time.is_none() || cycle == Some(wanted_cycle) {
                    if let Some(date) = date {
                        numerals = numerals_of(&dates, calendar, Length::of(date));
                    }
                    pattern
                } else {
                    let skeleton: String = tokens(&pattern)
                        .into_iter()
                        .filter_map(|token| match token {
                            Token::Field('a' | 'b' | 'B', _) | Token::Literal(_) => None,
                            Token::Field('h' | 'H' | 'K' | 'k', length) => {
                                Some(wanted_cycle.letter().to_string().repeat(length))
                            }
                            Token::Field(letter, length) => Some(letter.to_string().repeat(length)),
                        })
                        .collect();
                    with_hour_cycle(&patterns.best(&skeleton), wanted_cycle)
                }
            }
        };
        let (date_style, time_style) = match choice {
            Choice::Fields { .. } => (None, None),
            Choice::Styles { date, time } => (date, time),
        };
        let has_first_year_name = calendar == Calendar::Japanese && locale.language == "ja";
        Ok(DateTimeFormat {
            hour_cycle: HourCycle::of_pattern(&pattern),
            date_and_time: dates
                .texts("gregorian/DateTimePatterns")
                .get(8)
                .cloned()
                .unwrap_or_else(|| "{1} {0}".to_string()),
            ranges: OnceLock::new(),
            words: Words {
                zones: ZoneNames::new(&data_name, &region, digits.clone())?,
                day_periods: day_periods(&data_name),
                dates,
                digits,
                has_first_year_name,
            },
            locale,
            data_name,
            region,
            calendar,
            numbering,
            zone,
            pattern,
            date_style,
            time_style,
            numerals,
            patterns,
        })
    }

    /// `resolvedOptions()`
    pub(crate) fn resolved(&self) -> Value {
        let mut entries: Vec<(&str, Value)> = vec![
            ("locale", Value::text(self.locale.tag())),
            ("calendar", Value::text(self.calendar.name())),
            ("numberingSystem", Value::text(&self.numbering)),
            ("timeZone", Value::text(&self.zone.name)),
        ];
        if let Some(cycle) = self.hour_cycle {
            entries.push(("hourCycle", Value::text(cycle.name())));
            entries.push(("hour12", Value::Bool(cycle.has_halves())));
        }
        if self.date_style.is_none() && self.time_style.is_none() {
            entries.extend(self.resolved_fields());
        }
        for (name, style) in [
            ("dateStyle", self.date_style),
            ("timeStyle", self.time_style),
        ] {
            if let Some(style) = style {
                entries.push((name, Value::text(style)));
            }
        }
        Value::object(entries)
    }

    /// The fields of the pattern, by the options that name them.
    fn resolved_fields(&self) -> Vec<(&'static str, Value)> {
        let written: Vec<String> = tokens(&self.pattern)
            .into_iter()
            .filter_map(|token| match token {
                Token::Field(letter, length) => {
                    let letter = match letter {
                        'L' => 'M',
                        'c' => 'E',
                        'b' => 'B',
                        'h' | 'H' | 'K' | 'k' => 'j',
                        letter => letter,
                    };
                    Some(letter.to_string().repeat(length))
                }
                Token::Literal(_) => None,
            })
            .collect();
        let mut fields = Vec::new();
        for (option, values) in FIELDS {
            let value = values.iter().find(|(_, letters)| {
                written.iter().any(|written| {
                    written == letters
                        || (*letters == "EEE" && written.starts_with('E') && written.len() < 3)
                })
            });
            if let Some((value, _)) = value {
                fields.push((option, Value::text(*value)));
            }
        }
        if let Some(fraction) = written.iter().find(|written| written.starts_with('S')) {
            let digits = fraction.len().min(3) as f64;
            fields.push(("fractionalSecondDigits", Value::Number(digits)));
        }
        let zone = ZONE_NAMES
            .iter()
            .find(|(_, letters)| written.iter().any(|written| written == letters));
        if let Some((value, _)) = zone {
            fields.push(("timeZoneName", Value::text(*value)));
        }
        fields
    }

    pub(crate) fn format(&self, date: f64) -> Result<String, Error> {
        Ok(text_of(&self.parts(date)?))
    }

    pub(crate) fn format_to_parts(&self, date: f64) -> Result<Value, Error> {
        Ok(parts_value(&joined(self.parts(date)?)))
    }

    fn parts(&self, date: f64) -> Result<Vec<Part>, Error> {
        self.write(&self.pattern, time_value(date)?, self.numerals.as_ref())
    }

    /// The parts `pattern` writes of a time.
    fn write(
        &self,
        pattern: &str,
        milliseconds: i64,
        numerals: Option<&Numerals>,
    ) -> Result<Vec<Part>, Error> {
        let moment = self.moment(milliseconds)?;
        let tokens = tokens(pattern);
        let has = |wanted: char| {
            tokens
                .iter()
                .any(|token| matches!(token, Token::Field(letter, _) if *letter == wanted))
        };
        let around = Surroundings {
            is_exact_hour: (!has('m') || moment.minute == 0) && (!has('s') || moment.second == 0),
            has_first_year_name: self.words.has_first_year_name && pattern.contains('\u{5e74}'),
        };
        let mut parts: Vec<Part> = Vec::with_capacity(tokens.len());
        for token in &tokens {
            let part = match token {
                Token::Literal(literal) => Part::literal(unquoted(literal)),
                Token::Field(letter, length) => {
                    let text = self
                        .in_numerals(*letter, *length, &moment, numerals)
                        .unwrap_or_else(|| self.field(*letter, *length, &moment, around));
                    Part::new(kind_of(*letter), text)
                }
            };
            parts.push(part);
        }
        for part in &mut parts {
            // Older programs read the times back, and did not know the narrow space.
            if part.value.contains('\u{202f}') {
                part.value = part.value.replace('\u{202f}', " ");
            }
        }
        Ok(parts)
    }

    pub(crate) fn moment(&self, milliseconds: i64) -> Result<Moment, Error> {
        let local = milliseconds + self.zone.offset(milliseconds) * 1000;
        let days = local.div_euclid(MILLISECONDS_A_DAY);
        let rest = local.rem_euclid(MILLISECONDS_A_DAY);
        let day = self
            .calendar
            .day(days)
            .ok_or_else(|| Error::type_error("Invalid argument for Temporal [object Date]"))?;
        Ok(Moment {
            milliseconds,
            day,
            hour: rest / 3_600_000,
            minute: rest / 60_000 % 60,
            second: rest / 1000 % 60,
            millisecond: rest % 1000,
        })
    }

    /// A field of a date whose numbers are no digits, where the pattern says so.
    fn in_numerals(
        &self,
        letter: char,
        length: usize,
        moment: &Moment,
        numerals: Option<&Numerals>,
    ) -> Option<String> {
        let numerals = numerals?;
        if numerals.letter.is_some_and(|only| only != letter) {
            return None;
        }
        let day = &moment.day;
        let number = match letter {
            'y' => day.year,
            'M' | 'L' if length < 3 => day.month as i64 + 1,
            'd' => i64::from(day.day),
            _ => return None,
        };
        match numerals.system.as_str() {
            "hebr" => Some(hebrew(if letter == 'y' && (5001..6000).contains(&number) {
                number - 5000
            } else {
                number
            })),
            "hanidays" => Some(chinese_day(number)),
            "romanlow" => Some(roman(number)),
            "hanidec" => Some(Digits::new("hanidec", "-").write(number, length)),
            _ => None,
        }
    }

    fn field(&self, letter: char, length: usize, moment: &Moment, around: Surroundings) -> String {
        let words = &self.words;
        let day = &moment.day;
        let digits = &words.digits;
        let calendar = self.calendar.data_name();
        match letter {
            'G' if self.calendar.is_chinese() => {
                digits.write((day.year + 2636).div_euclid(60) + 1, 1)
            }
            'G' if self.calendar == Calendar::Iso8601 => String::new(),
            'G' => words.era(calendar, day.era, length),
            'y' | 'Y' | 'u' | 'r' => {
                let year = match letter {
                    'y' if self.calendar.is_chinese() => (day.year - 4).rem_euclid(60) + 1,
                    _ => day.year,
                };
                if around.has_first_year_name && letter == 'y' {
                    if year == 1 {
                        "\u{5143}".to_string()
                    } else {
                        digits.write(year, 1)
                    }
                } else if length == 2 && letter != 'r' {
                    digits.write_two(year)
                } else {
                    digits.write(year, length)
                }
            }
            'U' => {
                let year = usize::try_from((day.year - 4).rem_euclid(60)).unwrap_or_default();
                let names = words.dates.texts(&format!(
                    "{calendar}/cyclicNameSets/years/format/abbreviated"
                ));
                names.get(year).cloned().unwrap_or_default()
            }
            'M' | 'L' => self.month(letter, length, day),
            'd' => digits.write(i64::from(day.day), length),
            'E' | 'c' | 'e' => words.weekday(letter, length, day.weekday, &self.region, calendar),
            'a' | 'b' => words.half_of_day(moment.hour, length),
            'B' => words
                .part_of_day(moment.hour, around.is_exact_hour, length)
                .unwrap_or_else(|| words.half_of_day(moment.hour, length)),
            'h' => digits.write((moment.hour + 11) % 12 + 1, length),
            'H' => digits.write(moment.hour, length),
            'K' => digits.write(moment.hour % 12, length),
            'k' => digits.write((moment.hour + 23) % 24 + 1, length),
            'm' => digits.write(moment.minute, length),
            's' => digits.write(moment.second, length),
            'S' => {
                let fraction: String = format!("{:03}", moment.millisecond)
                    .chars()
                    .chain(std::iter::repeat('0'))
                    .take(length)
                    .collect();
                digits.of_text(&fraction)
            }
            'z' | 'v' | 'O' => {
                let is_long = length >= 4;
                let style = match letter {
                    'z' => Style::Specific { is_long },
                    'v' => Style::Generic { is_long },
                    _ => Style::Offset { is_long },
                };
                words.zones.write(&self.zone, moment.milliseconds, style)
            }
            _ => String::new(),
        }
    }

    fn month(&self, letter: char, length: usize, day: &Day) -> String {
        let words = &self.words;
        let calendar = self.calendar.data_name();
        let use_ = if letter == 'L' {
            "stand-alone"
        } else {
            "format"
        };
        let is_hebrew = self.calendar == Calendar::Hebrew;
        let (width, pattern) = match length {
            1 | 2 => {
                // Without Adar I the months after it move up.
                let number = if is_hebrew && day.month >= 6 && !is_hebrew_leap_year(day.year) {
                    day.month
                } else {
                    day.month + 1
                };
                let text = words.digits.write(number as i64, length);
                return words.repeated_month(calendar, "numeric/all", day, text);
            }
            3 => ("abbreviated", format!("{use_}/abbreviated")),
            4 => ("wide", format!("{use_}/wide")),
            _ => ("narrow", format!("{use_}/narrow")),
        };
        let index = if is_hebrew && day.month == 6 && is_hebrew_leap_year(day.year) {
            13
        } else {
            day.month
        };
        let names = words
            .dates
            .texts(&format!("{calendar}/monthNames/{use_}/{width}"));
        let name = names.get(index).cloned().unwrap_or_default();
        words.repeated_month(calendar, &pattern, day, name)
    }

    /// One of the dates of a range, by a pattern of its own: its parts, with the letters that
    /// wrote them.
    pub(crate) fn write_part_of_range(
        &self,
        pattern: &str,
        milliseconds: i64,
    ) -> Result<Vec<(Option<char>, Part)>, Error> {
        let letters = tokens(pattern).into_iter().map(|token| match token {
            Token::Field(letter, _) => Some(letter),
            Token::Literal(_) => None,
        });
        Ok(letters
            .zip(self.write(pattern, milliseconds, None)?)
            .collect())
    }

    /// The parts of `formatRange`, each with the date it is of.
    fn range(&self, start: &Value, end: &Value) -> Result<Vec<(Part, Source)>, Error> {
        if *start == Value::Undefined || *end == Value::Undefined {
            return Err(Error::type_error("Invalid time value"));
        }
        let start = start.to_number();
        let dates = [time_value(start)?, time_value(end.to_number())?];
        let patterns = match self.ranges.get() {
            Some(patterns) => patterns,
            None => {
                let patterns = RangePatterns::new(self)?;
                self.ranges.get_or_init(|| patterns)
            }
        };
        if let Some(parts) = range_parts(self, patterns, dates)? {
            return Ok(parts);
        }
        let parts = joined(self.parts(start)?);
        Ok(parts
            .into_iter()
            .map(|part| (part, Source::Shared))
            .collect())
    }

    pub(crate) fn format_range(&self, start: &Value, end: &Value) -> Result<String, Error> {
        let parts = self.range(start, end)?;
        Ok(parts.into_iter().map(|(part, _)| part.value).collect())
    }

    pub(crate) fn format_range_to_parts(&self, start: &Value, end: &Value) -> Result<Value, Error> {
        Ok(range_value(self.range(start, end)?))
    }
}

/// A time as a calendar and a clock show it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Moment {
    milliseconds: i64,
    pub(crate) day: Day,
    pub(crate) hour: i64,
    pub(crate) minute: i64,
    pub(crate) second: i64,
    pub(crate) millisecond: i64,
}

impl Words {
    fn era(&self, calendar: &str, era: usize, length: usize) -> String {
        let width = match length {
            1..=3 => "abbreviated",
            4 => "wide",
            _ => "narrow",
        };
        self.dates
            .text(&format!("{calendar}/eras/{width}/{era}"))
            .unwrap_or_default()
            .to_string()
    }

    fn weekday(
        &self,
        letter: char,
        length: usize,
        weekday: usize,
        region: &str,
        calendar: &str,
    ) -> String {
        if letter != 'E' && length < 3 {
            // The day's number in the week, from the day a week begins there.
            let weeks = &shared().weeks;
            let first = weeks
                .get(region)
                .or_else(|| weeks.get("001"))
                .and_then(|week| week.first())
                .map_or(1, |first| *first as usize);
            return self
                .digits
                .write(((weekday + 8 - first) % 7 + 1) as i64, length);
        }
        let use_ = if letter == 'c' {
            "stand-alone"
        } else {
            "format"
        };
        let width = match length {
            1..=3 => "abbreviated",
            4 => "wide",
            5 => "narrow",
            _ => "short",
        };
        self.dates
            .texts(&format!("{calendar}/dayNames/{use_}/{width}"))
            .get(weekday)
            .cloned()
            .unwrap_or_default()
    }

    /// "AM" or "PM"
    fn half_of_day(&self, hour: i64, length: usize) -> String {
        let markers = match length {
            1..=3 => "AmPmMarkersAbbr",
            4 => "AmPmMarkers",
            _ => "AmPmMarkersNarrow",
        };
        let names = self.dates.texts(&format!("gregorian/{markers}"));
        names
            .get(usize::from(hour >= 12))
            .cloned()
            .unwrap_or_default()
    }

    /// "in the afternoon"
    fn part_of_day(&self, hour: i64, is_exact_hour: bool, length: usize) -> Option<String> {
        let width = match length {
            1..=3 => "abbreviated",
            4 => "wide",
            _ => "narrow",
        };
        let word = |name: &str| {
            [width, "abbreviated"]
                .iter()
                .find_map(|width| {
                    self.dates
                        .text(&format!("gregorian/dayPeriod/format/{width}/{name}"))
                })
                .map(str::to_string)
        };
        let is_noon = is_exact_hour && hour == 12 && self.has_noon();
        is_noon
            .then(|| word("noon"))
            .flatten()
            .or_else(|| word(self.period_name(hour, false)?))
    }

    fn has_noon(&self) -> bool {
        self.day_periods.iter().any(|(name, _)| *name == "noon")
    }

    /// The part of the day an hour is in ("afternoon1").
    fn period_name(&self, hour: i64, with_halves: bool) -> Option<&'static str> {
        self.day_periods
            .iter()
            .find(|(name, period)| {
                let (Some(from), Some(before)) = (hour_of(&period.from), hour_of(&period.before))
                else {
                    return false;
                };
                let is_in = if from < before {
                    (from..before).contains(&hour)
                } else {
                    hour >= from || hour < before
                };
                is_in && (with_halves || !matches!(*name, "am" | "pm"))
            })
            .map(|(name, _)| *name)
    }

    /// A month's name or number, marked where the month is the repeated one of a Chinese year.
    fn repeated_month(&self, calendar: &str, kind: &str, day: &Day, month: String) -> String {
        if !day.is_repeated_month {
            return month;
        }
        self.dates
            .text(&format!("{calendar}/monthPatterns/{kind}/leap"))
            .map_or(month.clone(), |pattern| pattern.replace("{0}", &month))
    }
}

/// What the options ask for.
#[derive(Debug)]
enum Choice {
    /// The fields, as a skeleton with `j` for the hour, and whether the options name the hour.
    Fields { skeleton: String, has_hour: bool },
    Styles {
        date: Option<&'static str>,
        time: Option<&'static str>,
    },
}

impl Choice {
    fn read(method: DateMethod, options: &Options<'_>) -> Result<Choice, Error> {
        let mut skeleton = String::new();
        let mut given = HashSet::new();
        for (name, values) in FIELDS {
            let allowed: Vec<&'static str> = values.iter().map(|(value, _)| *value).collect();
            let Some(value) = options.one_of(name, &allowed)? else {
                continue;
            };
            given.insert(name);
            if let Some((_, letters)) = values.iter().find(|(known, _)| *known == value) {
                skeleton.push_str(letters);
            }
        }
        let fraction = options.number("fractionalSecondDigits", 1, 3)?;
        if let Some(digits) = fraction {
            given.insert("fractionalSecondDigits");
            skeleton.push_str(&"S".repeat(digits));
        }
        let zone_names = ZONE_NAMES.map(|(value, _)| value);
        let zone = options.one_of("timeZoneName", &zone_names)?;
        options.one_of("formatMatcher", &["basic", "best fit"])?;
        let date = options.one_of("dateStyle", &Length::ALL)?;
        let time = options.one_of("timeStyle", &Length::ALL)?;

        if date.is_some() || time.is_some() {
            if !given.is_empty() || zone.is_some() {
                return Err(Error::type_error("Invalid option : option"));
            }
            if date.is_some() && method == DateMethod::ToLocaleTimeString {
                return Err(Error::type_error("Invalid option : dateStyle"));
            }
            if time.is_some() && method == DateMethod::ToLocaleDateString {
                return Err(Error::type_error("Invalid option : timeStyle"));
            }
            return Ok(Choice::Styles { date, time });
        }

        let has_date = ["weekday", "year", "month", "day"]
            .iter()
            .any(|name| given.contains(name));
        let has_time = [
            "dayPeriod",
            "hour",
            "minute",
            "second",
            "fractionalSecondDigits",
        ]
        .iter()
        .any(|name| given.contains(name));
        let is_named = (has_date && method.wants_date()) || (has_time && method.wants_time());
        if !is_named {
            if method.wants_date() {
                skeleton.push_str("yMd");
            }
            if method.wants_time() && method != DateMethod::Format {
                skeleton.push_str("jms");
            }
        }
        if let Some((_, letters)) = ZONE_NAMES.iter().find(|(value, _)| Some(*value) == zone) {
            skeleton.push_str(letters);
        }
        Ok(Choice::Fields {
            skeleton,
            has_hour: given.contains("hour"),
        })
    }
}

/// The calendar people use in a region.
fn usual_calendar(region: &str) -> Calendar {
    shared()
        .calendars
        .get(region)
        .and_then(|calendars| calendars.first())
        .and_then(|name| Calendar::named(name))
        .unwrap_or(Calendar::Gregorian)
}

/// The letter of the hour a language writes in a region.
pub(crate) fn usual_hour(language: &str, region: &str) -> char {
    let hours = &shared().hours;
    hours
        .get(&format!("{language}_{region}"))
        .or_else(|| hours.get(region))
        .or_else(|| hours.get("001"))
        .and_then(|allowed| allowed.chars().next())
        .unwrap_or('H')
}

fn style_pattern(
    patterns: &Patterns,
    date: Option<&'static str>,
    time: Option<&'static str>,
) -> String {
    match (date, time) {
        (Some(date), Some(time)) => {
            let length = Length::of(date);
            patterns.join(
                patterns.date_style(length),
                patterns.time_style(Length::of(time)),
                length,
            )
        }
        (Some(date), None) => patterns.date_style(Length::of(date)).to_string(),
        (None, time) => patterns
            .time_style(Length::of(time.unwrap_or_default()))
            .to_string(),
    }
}

/// The way the numbers of a date of this length are written, where that is not with digits.
fn numerals_of(dates: &Bundles, calendar: Calendar, length: Length) -> Option<Numerals> {
    let path = format!(
        "{}/DateTimePatterns/{}",
        calendar.data_name(),
        4 + length as usize
    );
    let way = dates.get(&path)?.as_array()?.get(1)?.as_str()?;
    Some(match way.split_once('=') {
        Some((letter, system)) => Numerals {
            letter: letter.chars().next(),
            system: system.to_string(),
        },
        None => Numerals {
            letter: None,
            system: way.to_string(),
        },
    })
}

/// `pattern` with its hours counted as `cycle` does (V8's `ReplaceHourCycleInPattern`).
pub(crate) fn with_hour_cycle(pattern: &str, cycle: HourCycle) -> String {
    let mut out = String::with_capacity(pattern.len() + 1);
    let mut is_after_day = false;
    for token in tokens(pattern) {
        match token {
            Token::Field('h' | 'H' | 'K' | 'k', length) => {
                if is_after_day {
                    out.push(' ');
                }
                out.extend(std::iter::repeat_n(cycle.letter(), length));
            }
            Token::Field(letter, length) => out.extend(std::iter::repeat_n(letter, length)),
            Token::Literal(literal) => out.push_str(literal),
        }
        is_after_day = matches!(token, Token::Field('d', _));
    }
    out
}

/// The parts of the day a language knows, with their hours.
fn day_periods(locale: &str) -> Vec<(&'static str, &'static DayPeriod)> {
    let periods = &shared().day_periods;
    let mut name = locale;
    let rules = loop {
        if let Some(rules) = periods.locales.get(name) {
            break periods.rules.get(rules);
        }
        name = match name.rsplit_once('_') {
            Some((shorter, _)) => shorter,
            None => break None,
        };
    };
    let mut found: Vec<_> = rules
        .into_iter()
        .flatten()
        .map(|(name, period)| (name.as_str(), period))
        .collect();
    found.sort_by_key(|(name, _)| *name);
    found
}

fn hour_of(time: &Option<String>) -> Option<i64> {
    time.as_deref()?.split(':').next()?.parse().ok()
}

fn kind_of(letter: char) -> &'static str {
    match letter {
        'G' => "era",
        'y' | 'Y' | 'u' => "year",
        'r' => "relatedYear",
        'U' => "yearName",
        'M' | 'L' => "month",
        'd' => "day",
        'E' | 'c' | 'e' => "weekday",
        'a' | 'b' | 'B' => "dayPeriod",
        'h' | 'H' | 'K' | 'k' => "hour",
        'm' => "minute",
        's' => "second",
        'S' => "fractionalSecond",
        'z' | 'v' | 'O' => "timeZoneName",
        _ => "unknown",
    }
}

/// The milliseconds of a date's number (`TimeClip`).
pub(crate) fn time_value(date: f64) -> Result<i64, Error> {
    if !date.is_finite() || date.abs() > LAST_TIME {
        return Err(Error::range("Invalid time value"));
    }
    Ok(date.trunc() as i64)
}
