//! `Intl.DurationFormat`: "1 hr, 3 sec", "1:00:03".

use crate::data::{Bundles, Topic};
use crate::list::ListFormat;
use crate::locale::{numbering, requested, resolve, Locale};
use crate::number::{number_symbol, NumberFormat};
use crate::options::Options;
use crate::value::{joined, Error, Part, Value};

const SERVICE: &str = "Intl.DurationFormat";

/// The parts of a duration, largest first; the last three are parts of a second.
const UNITS: [&str; 10] = [
    "years",
    "months",
    "weeks",
    "days",
    "hours",
    "minutes",
    "seconds",
    "milliseconds",
    "microseconds",
    "nanoseconds",
];
const HOURS: usize = 4;
const MINUTES: usize = 5;
const SECONDS: usize = 6;

/// The names of the options that say when a unit is shown.
const DISPLAYS: [&str; 10] = [
    "yearsDisplay",
    "monthsDisplay",
    "weeksDisplay",
    "daysDisplay",
    "hoursDisplay",
    "minutesDisplay",
    "secondsDisplay",
    "millisecondsDisplay",
    "microsecondsDisplay",
    "nanosecondsDisplay",
];

/// How a unit is written: with its name, as digits between colons, or behind the point of the
/// seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitStyle {
    Named(&'static str),
    Numeric,
    TwoDigits,
    Fraction,
}

impl UnitStyle {
    fn is_digits(self) -> bool {
        matches!(self, UnitStyle::Numeric | UnitStyle::TwoDigits)
    }

    fn name(self) -> &'static str {
        match self {
            UnitStyle::Named(name) => name,
            UnitStyle::TwoDigits => "2-digit",
            UnitStyle::Numeric | UnitStyle::Fraction => "numeric",
        }
    }
}

#[derive(Debug)]
pub(crate) struct DurationFormat {
    locale: Locale,
    numbering: String,
    style: &'static str,
    /// Of each unit: its style, and whether it is shown when it is zero.
    units: [(UnitStyle, bool); 10],
    fraction_digits: Option<usize>,
    /// What stands between hours, minutes and seconds.
    separator: String,
    list: ListFormat,
}

/// A part of a duration's text with the unit it is of.
type UnitPart = (Part, Option<&'static str>);

impl DurationFormat {
    pub(crate) fn new(locales: &Value, options: &Value) -> Result<DurationFormat, Error> {
        let requested = requested(locales)?;
        let options = Options::object(SERVICE, options)?;
        options.check_matcher()?;
        let asked = options.key_type("numberingSystem")?;
        let style = options
            .one_of("style", &["long", "short", "narrow", "digital"])?
            .unwrap_or("short");
        let mut units = [(UnitStyle::Numeric, false); 10];
        let mut before = None;
        for (at, unit) in units.iter_mut().enumerate() {
            *unit = read_unit(&options, at, style, before)?;
            before = (at >= HOURS).then_some(unit.0);
        }
        let fraction_digits = options.number("fractionalDigits", 0, 9)?;

        let mut locale = resolve("DurationFormat", &requested);
        let settings = std::mem::take(&mut locale.keywords);
        let data = Bundles::open(Topic::Numbers, &locale.data_name())?;
        let numbering = numbering(asked, &settings, &mut locale, &data);
        let list_style = if style == "digital" { "short" } else { style };
        Ok(DurationFormat {
            list: ListFormat::with(locale.clone().without_settings(), "unit", list_style)?,
            separator: number_symbol(&data, &numbering, "timeSeparator"),
            locale,
            numbering,
            style,
            units,
            fraction_digits,
        })
    }

    pub(crate) fn resolved(&self) -> Value {
        let mut entries = vec![
            ("locale", Value::text(self.locale.tag())),
            ("numberingSystem", Value::text(&self.numbering)),
            ("style", Value::text(self.style)),
        ];
        for ((unit, display), (style, is_shown)) in UNITS.iter().zip(DISPLAYS).zip(self.units) {
            let shown = if is_shown { "always" } else { "auto" };
            entries.push((unit, Value::text(style.name())));
            entries.push((display, Value::text(shown)));
        }
        if let Some(digits) = self.fraction_digits {
            entries.push(("fractionalDigits", Value::Number(digits as f64)));
        }
        Value::object(entries)
    }

    /// `PartitionDurationFormatPattern`
    fn parts(&self, duration: &Value) -> Result<Vec<UnitPart>, Error> {
        let values = read_duration(duration)?;
        let is_negative = values.iter().any(|value| *value < 0);
        // The sign is written once, before the first number.
        let mut shows_sign = is_negative;
        let mut items: Vec<Vec<UnitPart>> = Vec::new();
        for (at, unit) in UNITS.iter().enumerate() {
            let (style, is_shown) = self.units[at];
            let UnitStyle::Named(display) = style else {
                items.push(self.digits(at, &values, &mut shows_sign)?);
                break;
            };
            let has_fraction = self.is_before_fraction(at);
            let value = if has_fraction {
                self.with_fraction(at, &values)
            } else {
                values[at].to_string()
            };
            let is_zero = value.bytes().all(|byte| matches!(byte, b'0' | b'.' | b'-'));
            if !is_shown && is_zero {
                continue;
            }
            let unit = unit.trim_end_matches('s');
            let options = vec![
                ("style", Value::text("unit")),
                ("unit", Value::text(unit)),
                ("unitDisplay", Value::text(display)),
            ];
            let parts = self.number(&value, options, has_fraction, &mut shows_sign)?;
            items.push(parts.into_iter().map(|part| (part, Some(unit))).collect());
            if has_fraction {
                break;
            }
        }
        items.retain(|item| !item.is_empty());
        Ok(self.join(items))
    }

    /// Whether the units behind this one are written as its fraction.
    fn is_before_fraction(&self, at: usize) -> bool {
        at >= SECONDS
            && self
                .units
                .get(at + 1)
                .is_some_and(|(style, _)| *style == UnitStyle::Fraction)
    }

    /// The number of a unit with the smaller ones as its fraction: "7.008009010".
    fn with_fraction(&self, at: usize, values: &[i64; 10]) -> String {
        let places = (values.len() - 1 - at) * 3;
        let total = values
            .iter()
            .skip(at)
            .fold(0_i128, |total, value| total * 1000 + i128::from(*value));
        let digits = format!("{:0width$}", total.unsigned_abs(), width = places + 1);
        let (whole, fraction) = digits.split_at(digits.len() - places);
        let sign = if total < 0 { "-" } else { "" };
        format!("{sign}{whole}.{fraction}")
    }

    /// `FormatNumericUnits`: hours, minutes and seconds with colons between them.
    fn digits(
        &self,
        first: usize,
        values: &[i64; 10],
        shows_sign: &mut bool,
    ) -> Result<Vec<UnitPart>, Error> {
        if first > SECONDS {
            return Ok(Vec::new());
        }
        let has_fraction = self.is_before_fraction(SECONDS);
        let seconds = if has_fraction {
            self.with_fraction(SECONDS, values)
        } else {
            values[SECONDS].to_string()
        };
        let has_seconds = seconds.bytes().any(|byte| (b'1'..=b'9').contains(&byte));
        let is_shown = |at: usize, has_value: bool| first <= at && (self.units[at].1 || has_value);
        let shows_hours = is_shown(HOURS, values[HOURS] != 0);
        let shows_seconds = is_shown(SECONDS, has_seconds);
        let shows_minutes =
            is_shown(MINUTES, values[MINUTES] != 0) || (shows_hours && shows_seconds);
        let mut parts: Vec<UnitPart> = Vec::new();
        for (at, unit, is_shown) in [
            (HOURS, "hour", shows_hours),
            (MINUTES, "minute", shows_minutes),
            (SECONDS, "second", shows_seconds),
        ] {
            if !is_shown {
                continue;
            }
            if !parts.is_empty() {
                parts.push((Part::literal(&self.separator), None));
            }
            let value = if at == SECONDS {
                seconds.clone()
            } else {
                values[at].to_string()
            };
            let mut options = vec![("useGrouping", Value::Bool(false))];
            if self.units[at].0 == UnitStyle::TwoDigits {
                options.push(("minimumIntegerDigits", Value::Number(2.0)));
            }
            let number = self.number(&value, options, at == SECONDS && has_fraction, shows_sign)?;
            parts.extend(number.into_iter().map(|part| (part, Some(unit))));
        }
        Ok(parts)
    }

    fn number(
        &self,
        value: &str,
        mut options: Vec<(&str, Value)>,
        has_fraction: bool,
        shows_sign: &mut bool,
    ) -> Result<Vec<Part>, Error> {
        let value = if std::mem::take(shows_sign) {
            format!("-{}", value.trim_start_matches('-'))
        } else {
            value.trim_start_matches('-').to_string()
        };
        options.push(("numberingSystem", Value::text(&self.numbering)));
        if has_fraction {
            let (least, most) = self
                .fraction_digits
                .map_or((0, 9), |digits| (digits, digits));
            options.extend([
                ("minimumFractionDigits", Value::Number(least as f64)),
                ("maximumFractionDigits", Value::Number(most as f64)),
                ("roundingMode", Value::text("trunc")),
            ]);
        }
        let format = NumberFormat::new(
            "Intl.NumberFormat",
            &Value::Text(self.locale.base()),
            &Value::object(options),
        )?;
        Ok(format.tidy_parts(&Value::Text(value)))
    }

    /// The items as the language lists them: "1 hr, 3 sec".
    fn join(&self, items: Vec<Vec<UnitPart>>) -> Vec<UnitPart> {
        // The list knows an item by its number and leaves its parts alone.
        let marks = (0..items.len())
            .map(|at| vec![Part::new("element", at.to_string())])
            .collect();
        let mut items: Vec<_> = items.into_iter().map(Some).collect();
        let mut parts = Vec::new();
        for part in joined(self.list.join(marks)) {
            let item = (part.kind == "element")
                .then(|| part.value.parse::<usize>().ok())
                .flatten();
            match item.and_then(|at| items.get_mut(at)?.take()) {
                Some(item) => parts.extend(item),
                None => parts.push((part, None)),
            }
        }
        parts
    }

    pub(crate) fn format(&self, duration: &Value) -> Result<String, Error> {
        let parts = self.parts(duration)?;
        Ok(parts.into_iter().map(|(part, _)| part.value).collect())
    }

    pub(crate) fn format_to_parts(&self, duration: &Value) -> Result<Value, Error> {
        let parts = self.parts(duration)?;
        Ok(Value::List(
            parts
                .into_iter()
                .map(|(part, unit)| {
                    let mut entries = vec![
                        ("type", Value::text(part.kind)),
                        ("value", Value::text(part.value)),
                    ];
                    if let Some(unit) = unit {
                        entries.push(("unit", Value::text(unit)));
                    }
                    Value::object(entries)
                })
                .collect(),
        ))
    }
}

/// `GetDurationUnitOptions`: the style of the unit `UNITS[at]`, and whether it is shown when it
/// is zero. `before` is the style of the unit before it, from the hours on.
fn read_unit(
    options: &Options<'_>,
    at: usize,
    base: &'static str,
    before: Option<UnitStyle>,
) -> Result<(UnitStyle, bool), Error> {
    let allowed: &[&'static str] = match at {
        0..HOURS => &["long", "short", "narrow"],
        HOURS..=SECONDS => &["long", "short", "narrow", "numeric", "2-digit"],
        _ => &["long", "short", "narrow", "numeric"],
    };
    let given = options.one_of(UNITS[at], allowed)?;
    let follows_digits =
        before.is_some_and(|before| before.is_digits() || before == UnitStyle::Fraction);
    let is_clock = (HOURS..=SECONDS).contains(&at);
    let (name, mut is_shown) = match given {
        Some(given) => (given, true),
        None if base == "digital" => {
            let name = if at < HOURS { "short" } else { "numeric" };
            (name, is_clock)
        }
        None if follows_digits => ("numeric", matches!(at, MINUTES | SECONDS)),
        None => (base, false),
    };
    let mut style = match name {
        "numeric" => UnitStyle::Numeric,
        "2-digit" => UnitStyle::TwoDigits,
        name => UnitStyle::Named(name),
    };
    if style == UnitStyle::Numeric && at > SECONDS {
        style = UnitStyle::Fraction;
        is_shown = false;
    }
    let shown = options.one_of(DISPLAYS[at], &["auto", "always"])?;
    is_shown = shown.map_or(is_shown, |shown| shown == "always");
    let is_wrong = match before {
        _ if is_shown && style == UnitStyle::Fraction => true,
        Some(UnitStyle::Fraction) => style != UnitStyle::Fraction,
        Some(before) if before.is_digits() => matches!(style, UnitStyle::Named(_)),
        _ => false,
    };
    if is_wrong {
        return Err(Error::range("Invalid object : #<Object>"));
    }
    if matches!(at, MINUTES | SECONDS) && before.is_some_and(UnitStyle::is_digits) {
        style = UnitStyle::TwoDigits;
    }
    Ok((style, is_shown))
}

/// `ToDurationRecord`
fn read_duration(duration: &Value) -> Result<[i64; 10], Error> {
    let error = |kind: fn(String) -> Error, words: &str| kind(format!("Temporal error: {words}"));
    let mut values = [0_i64; 10];
    match duration {
        Value::Text(text) => values = read_iso(text)?,
        Value::Object(_) | Value::List(_) => {
            let mut is_empty = true;
            for (unit, value) in UNITS.iter().zip(&mut values) {
                let given = duration.get(unit);
                if *given == Value::Undefined {
                    continue;
                }
                is_empty = false;
                let number = given.to_number();
                if !number.is_finite() || number.fract() != 0.0 {
                    return Err(error(Error::range, "Expected finite integer."));
                }
                *value = number as i64;
            }
            if is_empty {
                return Err(error(
                    Error::type_error,
                    "Did not provide any valid Duration fields.",
                ));
            }
        }
        _ => {
            return Err(error(
                Error::type_error,
                "Duration argument must be Duration or string.",
            ))
        }
    }
    // `IsValidDuration`
    let has_both_signs = values.iter().any(|value| *value < 0) && values.iter().any(|v| *v > 0);
    let is_long = values
        .iter()
        .take(3)
        .any(|value| value.unsigned_abs() >= 1 << 32);
    let weights: [i128; 7] = [
        86_400_000_000_000,
        3_600_000_000_000,
        60_000_000_000,
        1_000_000_000,
        1_000_000,
        1_000,
        1,
    ];
    let nanoseconds: i128 = values
        .iter()
        .skip(3)
        .zip(weights)
        .map(|(value, weight)| i128::from(*value) * weight)
        .sum();
    if has_both_signs || is_long || nanoseconds.unsigned_abs() >= (1 << 53) * 1_000_000_000 {
        return Err(error(Error::range, "Duration was not valid."));
    }
    Ok(values)
}

/// A duration as ISO 8601 writes it: "P1DT2H3.5S".
fn read_iso(text: &str) -> Result<[i64; 10], Error> {
    let error = |words: &str| Error::range(format!("Temporal error: {words}"));
    let (is_negative, rest) = match text.strip_prefix(['-', '+']) {
        Some(rest) => (text.starts_with('-'), rest),
        None => (false, text),
    };
    let Some(mut rest) = rest.strip_prefix(['P', 'p']) else {
        return Err(error("Invalid duration designator."));
    };
    if rest.is_empty() {
        return Err(error("Parsing ended abruptly."));
    }
    let mut values = [0_i64; 10];
    let mut letters: &[(char, usize)] = &[('Y', 0), ('M', 1), ('W', 2), ('D', 3)];
    if let Some(time) = rest.strip_prefix(['T', 't']) {
        letters = &[('H', HOURS), ('M', MINUTES), ('S', SECONDS)];
        rest = time;
        if rest.is_empty() {
            return Err(error("Invalid time duration designator."));
        }
    }
    while !rest.is_empty() {
        if let Some(time) = rest
            .strip_prefix(['T', 't'])
            .filter(|_| letters.first().is_none_or(|(_, unit)| *unit < HOURS))
        {
            letters = &[('H', HOURS), ('M', MINUTES), ('S', SECONDS)];
            rest = time;
            if rest.is_empty() {
                return Err(error("Invalid time duration designator."));
            }
        }
        let end = rest
            .find(|letter: char| !letter.is_ascii_digit())
            .unwrap_or(rest.len());
        let (whole, after) = rest.split_at(end);
        let mut fraction = "";
        let mut after = after;
        if let Some(digits) = after.strip_prefix(['.', ',']) {
            let end = digits
                .find(|letter: char| !letter.is_ascii_digit())
                .unwrap_or(digits.len());
            (fraction, after) = digits.split_at(end);
            if fraction.is_empty() || fraction.len() > 9 {
                return Err(error("Invalid fraction."));
            }
        }
        let designator = after
            .chars()
            .next()
            .map(|letter| letter.to_ascii_uppercase());
        let place = letters
            .iter()
            .position(|(letter, _)| Some(*letter) == designator)
            .filter(|_| !whole.is_empty());
        let Some(place) = place else {
            return Err(error("Invalid duration designator."));
        };
        let (_, unit) = letters[place];
        letters = &letters[place + 1..];
        rest = after.get(1..).unwrap_or_default();
        values[unit] = whole
            .parse()
            .map_err(|_| error("Duration was not valid."))?;
        if !fraction.is_empty() {
            if unit < HOURS || !rest.is_empty() {
                return Err(error("Invalid fraction."));
            }
            read_fraction(fraction, unit, &mut values);
        }
    }
    if is_negative {
        for value in &mut values {
            *value = -*value;
        }
    }
    Ok(values)
}

/// Spreads the fraction of the unit `UNITS[unit]` over the smaller ones.
fn read_fraction(fraction: &str, unit: usize, values: &mut [i64; 10]) {
    let billionths: i64 = format!("{fraction:0<9}").parse().unwrap_or_default();
    let seconds = match unit {
        HOURS => 3600,
        MINUTES => 60,
        _ => 1,
    };
    let mut rest = billionths * seconds;
    for (at, size) in [
        (MINUTES, 60_000_000_000),
        (SECONDS, 1_000_000_000),
        (SECONDS + 1, 1_000_000),
        (SECONDS + 2, 1_000),
        (SECONDS + 3, 1),
    ] {
        if at > unit {
            values[at] = rest / size;
            rest %= size;
        }
    }
}
