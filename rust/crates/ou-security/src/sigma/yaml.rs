//! YAML as js-yaml 4's `loadAll` reads it, for the rules a person pastes: its types for plain
//! scalars (null, booleans, numbers, dates), a map's keys as text, merge keys and aliases. What
//! it refuses - a key given twice, an unknown tag - is refused.

use crate::log_parsers::js::js_number_to_string;
use chrono::{DateTime, NaiveDate, NaiveTime, TimeDelta, Utc};
use std::collections::HashMap;
use yaml_rust2::parser::{Event, Parser, Tag};
use yaml_rust2::scanner::TScalarStyle;

/// The most values a text may write, and the most its anchors and aliases may copy: an alias
/// inside another, again and again, would otherwise make a few lines into more than memory holds.
const MAX_VALUES: usize = 100_000;

/// The bytes of a text that weigh as much as a value when an alias copies it.
const TEXT_PER_VALUE: usize = 64;

/// How deep a text may nest its lists and maps, those an alias brings with them: every level is
/// copied, compared and freed a step of the stack deeper, and a stack that runs out ends the
/// process. A rule nests less than ten.
const MAX_LEVELS: usize = 100;

/// A value of the YAML.
#[derive(Debug, Clone, PartialEq)]
pub enum YamlValue {
    /// Nothing.
    Null,
    /// A boolean.
    Bool(bool),
    /// A number.
    Number(f64),
    /// Text.
    Text(String),
    /// A date, which JavaScript reads as an object; its text is how it writes it.
    Date(String),
    /// A list.
    List(Vec<YamlValue>),
    /// A map, each key once, in the order written.
    Map(Vec<(String, YamlValue)>),
}

impl YamlValue {
    /// `map[key]`; `None` when it is no map, or has no such key (`undefined`).
    pub fn get(&self, key: &str) -> Option<&YamlValue> {
        self.entries()?
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    /// A map's entries.
    pub fn entries(&self) -> Option<&[(String, YamlValue)]> {
        match self {
            Self::Map(entries) => Some(entries),
            _ => None,
        }
    }

    /// As JavaScript writes it (`String(value)`).
    pub fn to_text(&self) -> String {
        match self {
            Self::Null => "null".to_owned(),
            Self::Bool(value) => value.to_string(),
            Self::Number(value) => js_number_to_string(*value),
            Self::Text(text) | Self::Date(text) => text.clone(),
            Self::List(items) => items
                .iter()
                .map(|item| match item {
                    Self::Null => String::new(),
                    item => item.to_text(),
                })
                .collect::<Vec<_>>()
                .join(","),
            Self::Map(_) => "[object Object]".to_owned(),
        }
    }

    /// Whether `value || other` is the other in JavaScript.
    pub fn is_falsy(&self) -> bool {
        match self {
            Self::Null | Self::Bool(false) => true,
            Self::Number(value) => *value == 0.0 || value.is_nan(),
            Self::Text(text) => text.is_empty(),
            _ => false,
        }
    }

    /// How many values a copy of it is, a long text as many as it takes the room of.
    fn count(&self) -> usize {
        let of_text = |text: &str| text.len() / TEXT_PER_VALUE;
        1 + match self {
            Self::Text(text) | Self::Date(text) => of_text(text),
            Self::List(items) => items.iter().map(Self::count).sum(),
            Self::Map(entries) => entries
                .iter()
                .map(|(key, value)| of_text(key) + value.count())
                .sum(),
            _ => 0,
        }
    }

    /// How many lists and maps deep it goes.
    fn levels(&self) -> usize {
        match self {
            Self::List(items) => 1 + items.iter().map(Self::levels).max().unwrap_or(0),
            Self::Map(entries) => 1 + entries.iter().map(|(_, v)| v.levels()).max().unwrap_or(0),
            _ => 0,
        }
    }
}

fn integer(text: &str) -> Option<f64> {
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('+').unwrap_or(text)),
    };
    let (radix, digits) = match digits.get(..2) {
        Some("0b") => (2, &digits[2..]),
        Some("0x") => (16, &digits[2..]),
        Some("0o") => (8, &digits[2..]),
        _ => (10, digits),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let magnitude = digits
        .chars()
        .filter_map(|c| c.to_digit(radix))
        .fold(0.0, |value, digit| {
            value * f64::from(radix) + f64::from(digit)
        });
    let magnitude = if radix == 10 {
        digits.parse().unwrap_or(magnitude)
    } else {
        magnitude
    };
    Some(sign * magnitude).filter(|value| value.is_finite())
}

fn float(text: &str) -> Option<f64> {
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    match unsigned {
        ".inf" | ".Inf" | ".INF" => {
            return Some(if text.starts_with('-') {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            })
        }
        ".nan" | ".NaN" | ".NAN" if text == unsigned => return Some(f64::NAN),
        _ => {}
    }
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    let all_digits = |text: &str| text.chars().all(|c| c.is_ascii_digit());
    let is_mantissa = match mantissa.split_once('.') {
        Some((whole, fraction)) => {
            (!whole.is_empty() || (!fraction.is_empty() && text == unsigned))
                && all_digits(whole)
                && all_digits(fraction)
        }
        None => !mantissa.is_empty() && all_digits(mantissa),
    };
    let is_exponent = exponent.is_none_or(|exponent| {
        let digits = exponent.strip_prefix(['-', '+']).unwrap_or(exponent);
        !digits.is_empty() && all_digits(digits)
    });
    (is_mantissa && is_exponent)
        .then(|| text.parse::<f64>().ok())
        .flatten()
        .filter(|value| value.is_finite())
}

fn digits(text: &str, from: usize, to: usize) -> Option<u32> {
    text.get(from..to)
        .filter(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))?
        .parse()
        .ok()
}

/// `2026-12-17`, or a date with its time (js-yaml's timestamp type).
fn timestamp(text: &str) -> Option<DateTime<Utc>> {
    let bytes = text.as_bytes();
    if bytes.get(4) != Some(&b'-') {
        return None;
    }
    let year = i32::try_from(digits(text, 0, 4)?).ok()?;
    if text.len() == 10 {
        return (bytes.get(7) == Some(&b'-'))
            .then(|| NaiveDate::from_ymd_opt(year, digits(text, 5, 7)?, digits(text, 8, 10)?))
            .flatten()
            .map(|date| date.and_time(NaiveTime::MIN).and_utc());
    }
    let (date, time) = text.split_once(['T', 't', ' ', '\t'])?;
    let mut parts = date.splitn(3, '-').skip(1);
    let part = |text: Option<&str>| {
        text.filter(|t| t.len() <= 2)
            .and_then(|t| digits(t, 0, t.len()))
    };
    let (month, day) = (part(parts.next())?, part(parts.next())?);
    let time = time.trim_start_matches([' ', '\t']);
    let zone_at = time
        .find(|c: char| !(c.is_ascii_digit() || c == ':' || c == '.'))
        .unwrap_or(time.len());
    let (clock, zone) = time.split_at(zone_at);
    let mut clock = clock.splitn(3, ':');
    let hour = part(clock.next())?;
    let minute = clock
        .next()
        .filter(|t| t.len() == 2)
        .and_then(|t| digits(t, 0, 2))?;
    let seconds = clock.next()?;
    let (second, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    let second = digits(second, 0, second.len()).filter(|_| second.len() == 2)?;
    let millis = format!("{:0<3}", fraction.chars().take(3).collect::<String>());
    let time = NaiveTime::from_hms_milli_opt(hour, minute, second, millis.parse().ok()?)?;
    let at = NaiveDate::from_ymd_opt(year, month, day)?
        .and_time(time)
        .and_utc();
    let zone = zone.trim_start_matches([' ', '\t']);
    match zone.as_bytes().first() {
        None => Some(at),
        Some(b'Z') if zone.len() == 1 => Some(at),
        Some(sign @ (b'+' | b'-')) => {
            let (hours, minutes) = zone[1..].split_once(':').unwrap_or((&zone[1..], "0"));
            let offset = i64::from(part(Some(hours))?) * 60 + i64::from(part(Some(minutes))?);
            let offset = TimeDelta::minutes(if *sign == b'-' { -offset } else { offset });
            at.checked_sub_signed(offset)
        }
        Some(_) => None,
    }
}

/// How JavaScript writes a date (`String(date)`), in UTC.
fn date_text(at: DateTime<Utc>) -> String {
    at.format("%a %b %d %Y %H:%M:%S GMT+0000 (Coordinated Universal Time)")
        .to_string()
}

fn plain(text: &str) -> YamlValue {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => YamlValue::Null,
        "true" | "True" | "TRUE" => YamlValue::Bool(true),
        "false" | "False" | "FALSE" => YamlValue::Bool(false),
        _ => integer(text)
            .or_else(|| float(text))
            .map(YamlValue::Number)
            .or_else(|| timestamp(text).map(|at| YamlValue::Date(date_text(at))))
            .unwrap_or_else(|| YamlValue::Text(text.to_owned())),
    }
}

/// The core tag's name, `""` for a value that has none, or the tag that is none of them.
fn tag_name(tag: Option<&Tag>) -> Result<String, String> {
    let Some(tag) = tag else {
        return Ok(String::new());
    };
    let full = format!("{}{}", tag.handle, tag.suffix);
    if full == "!" {
        return Ok("str".to_owned());
    }
    match full.strip_prefix("tag:yaml.org,2002:") {
        Some(name @ ("str" | "int" | "float" | "bool" | "null" | "timestamp" | "seq" | "map")) => {
            Ok(name.to_owned())
        }
        _ => Err(format!("unknown tag !<{full}>")),
    }
}

fn scalar(text: String, style: TScalarStyle, tag: Option<&Tag>) -> Result<YamlValue, String> {
    let name = tag_name(tag)?;
    let value = match (name.as_str(), style) {
        ("", TScalarStyle::Plain) => return Ok(plain(&text)),
        ("" | "str", _) => return Ok(YamlValue::Text(text)),
        _ => plain(&text),
    };
    let fits = matches!(
        (name.as_str(), &value),
        ("int" | "float", YamlValue::Number(_))
            | ("bool", YamlValue::Bool(_))
            | ("null", YamlValue::Null)
            | ("timestamp", YamlValue::Date(_))
    );
    if fits {
        Ok(value)
    } else {
        Err(format!(
            "cannot resolve a node with !<tag:yaml.org,2002:{name}> explicit tag"
        ))
    }
}

enum Frame {
    List(usize, Vec<YamlValue>),
    Map {
        anchor: usize,
        entries: Vec<(String, YamlValue)>,
        /// Those a merge brought, which a key of the map itself replaces.
        merged: Vec<String>,
        key: Option<(String, bool)>,
    },
}

impl Frame {
    fn add(&mut self, value: YamlValue, is_plain_merge_key: bool) -> Result<(), String> {
        match self {
            Self::List(_, items) => items.push(value),
            Self::Map {
                entries,
                merged,
                key,
                ..
            } => match key.take() {
                None => *key = Some((value.to_text(), is_plain_merge_key)),
                Some((_, true)) => merge(entries, merged, value)?,
                Some((name, false)) => {
                    if let Some(at) = entries.iter().position(|(known, _)| *known == name) {
                        let Some(brought) = merged.iter().position(|known| *known == name) else {
                            return Err("duplicated mapping key".to_owned());
                        };
                        merged.remove(brought);
                        entries[at].1 = value;
                    } else {
                        entries.push((name, value));
                    }
                }
            },
        }
        Ok(())
    }

    fn finish(self) -> (usize, YamlValue) {
        match self {
            Self::List(anchor, items) => (anchor, YamlValue::List(items)),
            Self::Map {
                anchor, entries, ..
            } => (anchor, YamlValue::Map(entries)),
        }
    }
}

/// `<<: *other`: what the map does not say itself.
fn merge(
    entries: &mut Vec<(String, YamlValue)>,
    merged: &mut Vec<String>,
    value: YamlValue,
) -> Result<(), String> {
    let sources = match value {
        YamlValue::List(items) => items,
        value => vec![value],
    };
    for source in sources {
        let YamlValue::Map(source) = source else {
            return Err(
                "cannot merge mappings; the provided source object is unacceptable".to_owned(),
            );
        };
        for (key, value) in source {
            if !entries.iter().any(|(known, _)| *known == key) {
                merged.push(key.clone());
                entries.push((key, value));
            }
        }
    }
    Ok(())
}

/// Every document of a text, the empty ones too.
///
/// # Errors
///
/// When it is no YAML, saying why and where.
pub fn load_all(text: &str) -> Result<Vec<YamlValue>, String> {
    let mut parser = Parser::new_from_str(text);
    let mut documents: Vec<YamlValue> = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut anchors: HashMap<usize, YamlValue> = HashMap::new();
    let mut values = 0_usize;
    let mut copied = 0_usize;
    loop {
        let (event, mark) = parser.next_token().map_err(|error| error.to_string())?;
        let at = |reason: String| format!("{reason} ({}:{})", mark.line(), mark.col() + 1);
        let around = stack.len();
        let fits = |levels: usize| {
            if around + levels > MAX_LEVELS {
                return Err(at("it is nested too deeply".to_owned()));
            }
            Ok(())
        };
        let mut is_merge_key = false;
        let (anchor, value) = match event {
            Event::StreamStart | Event::Nothing | Event::DocumentStart | Event::DocumentEnd => {
                continue
            }
            Event::StreamEnd => return Ok(documents),
            Event::SequenceStart(anchor, tag) => {
                if !matches!(tag_name(tag.as_ref()).map_err(at)?.as_str(), "" | "seq") {
                    return Err(at("unacceptable node kind for a tag".to_owned()));
                }
                fits(1)?;
                stack.push(Frame::List(anchor, Vec::new()));
                continue;
            }
            Event::MappingStart(anchor, tag) => {
                if !matches!(tag_name(tag.as_ref()).map_err(at)?.as_str(), "" | "map") {
                    return Err(at("unacceptable node kind for a tag".to_owned()));
                }
                fits(1)?;
                stack.push(Frame::Map {
                    anchor,
                    entries: Vec::new(),
                    merged: Vec::new(),
                    key: None,
                });
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => match stack.pop() {
                Some(frame) => frame.finish(),
                None => return Err(at("unexpected end of a collection".to_owned())),
            },
            Event::Scalar(text, style, anchor, tag) => {
                is_merge_key = text == "<<" && style == TScalarStyle::Plain && tag.is_none();
                (anchor, scalar(text, style, tag.as_ref()).map_err(at)?)
            }
            Event::Alias(anchor) => {
                let value = anchors
                    .get(&anchor)
                    .cloned()
                    .ok_or_else(|| at("unidentified alias".to_owned()))?;
                copied += value.count();
                fits(value.levels())?;
                (0, value)
            }
        };
        values += 1;
        if anchor != 0 {
            // The copy its aliases are read from.
            copied += value.count();
        }
        if values > MAX_VALUES || copied > MAX_VALUES {
            return Err(at("it holds too many values".to_owned()));
        }
        if anchor != 0 {
            anchors.insert(anchor, value.clone());
        }
        match stack.last_mut() {
            Some(frame) => frame.add(value, is_merge_key).map_err(at)?,
            None => documents.push(value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn one(text: &str) -> Result<YamlValue, String> {
        Ok(load_all(text)?
            .into_iter()
            .next()
            .unwrap_or(YamlValue::Null))
    }

    fn text(value: &str) -> YamlValue {
        YamlValue::Text(value.to_owned())
    }

    #[test]
    fn plain_scalars_are_what_js_yaml_reads_them_as() -> TestResult {
        for (written, read) in [
            ("~", YamlValue::Null),
            ("", YamlValue::Null),
            ("True", YamlValue::Bool(true)),
            ("yes", text("yes")),
            ("22", YamlValue::Number(22.0)),
            ("-0x1F", YamlValue::Number(-31.0)),
            ("010", YamlValue::Number(10.0)),
            ("0o17", YamlValue::Number(15.0)),
            ("1_000", text("1_000")),
            ("1.5e3", YamlValue::Number(1500.0)),
            (".5", YamlValue::Number(0.5)),
            ("1e999", text("1e999")),
            ("10.0.0.1", text("10.0.0.1")),
            ("T1059", text("T1059")),
            ("'22'", text("22")),
            ("!!str 22", text("22")),
        ] {
            assert_eq!(
                one(&format!("a: {written}"))?.get("a"),
                Some(&read),
                "{written}"
            );
        }
        let date = one("a: 2026-12-17")?.get("a").cloned();
        assert_eq!(
            date,
            Some(YamlValue::Date(
                "Thu Dec 17 2026 00:00:00 GMT+0000 (Coordinated Universal Time)".to_owned()
            ))
        );
        assert_eq!(
            timestamp("2001-12-14t21:59:43.10-05:00").map(|at| at.to_rfc3339()),
            Some("2001-12-15T02:59:43.100+00:00".to_owned())
        );
        assert!(timestamp("2001-12-14 21:59").is_none());
        Ok(())
    }

    #[test]
    fn documents_aliases_and_merge_keys_are_read() -> TestResult {
        let documents = load_all("a: 1\n---\n---\nb: 2\n")?;
        assert_eq!(documents.len(), 3);
        assert_eq!(documents[1], YamlValue::Null);
        let merged = one("base: &b {x: 1, y: 2}\nuse:\n  <<: *b\n  y: 3\nagain: *b\n")?;
        let use_ = merged.get("use").ok_or("use")?;
        assert_eq!(use_.get("x"), Some(&YamlValue::Number(1.0)));
        assert_eq!(use_.get("y"), Some(&YamlValue::Number(3.0)));
        assert_eq!(
            merged.get("again").and_then(|m| m.get("y")),
            Some(&YamlValue::Number(2.0))
        );
        Ok(())
    }

    #[test]
    fn what_js_yaml_refuses_is_refused_with_where_it_is() {
        for wrong in [
            "a: 1\na: 2\n",
            "a: !!int x",
            "a: !custom 1",
            "a: [1",
            "a: *none",
        ] {
            assert!(load_all(wrong).is_err(), "{wrong}");
        }
        let error = load_all("a: 1\na: 2\n").err().unwrap_or_default();
        assert!(
            error.contains("duplicated mapping key") && error.contains("(2:"),
            "{error}"
        );
    }

    #[test]
    fn aliases_of_aliases_never_grow_past_what_memory_holds() {
        let mut bomb = "a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n".to_owned();
        for level in 1..20 {
            let previous = format!("*a{}", level - 1);
            bomb.push_str(&format!(
                "a{level}: &a{level} [{}]\n",
                [previous.as_str(); 10].join(", ")
            ));
        }
        let refused = load_all(&bomb).err().unwrap_or_default();
        assert!(refused.contains("too many values"), "{refused}");
    }

    #[test]
    fn a_long_text_counts_as_the_room_it_takes_each_time_it_is_copied() {
        let long = "x".repeat(100_000);
        let copied = |uses: String| load_all(&format!("a: &a {long}\nb: [{uses}]\n"));
        for uses in [
            "*a,".repeat(1_000),
            "{*a : 1},".repeat(1_000),
            // A list in a list, each with a name of its own.
            format!("{}*a{}", "&b [".repeat(90), "]".repeat(90)),
        ] {
            let refused = copied(uses).err().unwrap_or_default();
            assert!(refused.contains("too many values (2:"), "{refused}");
        }
        assert!(copied(format!("*a, *a, {long}")).is_ok());

        // Most of the values a rule may hold, in a list with a name.
        let listed = "1,".repeat(90_000);
        assert!(load_all(&format!("a: &a [{listed}]\n")).is_ok());
        assert!(load_all(&format!("a: &a [{listed}]\nb: *a\n")).is_err());
    }

    /// The levels an alias brings count where it stands.
    #[test]
    fn lists_in_lists_are_read_a_hundred_deep_whether_written_or_an_alias() {
        let nested = |levels: usize| format!("{}x{}", "[".repeat(levels), "]".repeat(levels));
        let written = |levels: usize| load_all(&format!("a: {}", nested(levels)));
        assert!(written(99).is_ok());
        let refused = written(100).err().unwrap_or_default();
        assert!(refused.contains("nested too deeply (1:"), "{refused}");

        let with_alias = |levels: usize| {
            load_all(&format!(
                "a: &deep {}\nb: {}\n",
                nested(60),
                nested(levels).replace('x', "*deep")
            ))
        };
        assert!(with_alias(39).is_ok());
        let refused = with_alias(40).err().unwrap_or_default();
        assert!(refused.contains("nested too deeply (2:"), "{refused}");
    }
}
