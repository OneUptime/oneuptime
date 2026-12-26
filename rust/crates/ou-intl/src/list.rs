//! `Intl.ListFormat`: "a, b, and c".

use crate::data::{Bundles, Topic};
use crate::locale::{requested, resolve, Locale};
use crate::options::Options;
use crate::value::{joined, parts_value, text_of, Error, Part, Value};

const SERVICE: &str = "Intl.ListFormat";

#[derive(Debug)]
pub(crate) struct ListFormat {
    locale: Locale,
    kind: &'static str,
    style: &'static str,
    /// The patterns of two items, and of the first two, those between and the last of more.
    two: String,
    start: String,
    middle: String,
    end: String,
}

impl ListFormat {
    pub(crate) fn new(locales: &Value, options: &Value) -> Result<ListFormat, Error> {
        let requested = requested(locales)?;
        let options = Options::object(SERVICE, options)?;
        options.check_matcher()?;
        let kind = options
            .one_of("type", &["conjunction", "disjunction", "unit"])?
            .unwrap_or("conjunction");
        let style = options
            .one_of("style", &["long", "short", "narrow"])?
            .unwrap_or("long");
        let locale = resolve("ListFormat", &requested).without_settings();
        ListFormat::with(locale, kind, style)
    }

    pub(crate) fn with(
        locale: Locale,
        kind: &'static str,
        style: &'static str,
    ) -> Result<ListFormat, Error> {
        let data = Bundles::open(Topic::Lists, &locale.data_name())?;
        let name = match kind {
            "disjunction" => "or",
            "unit" => "unit",
            _ => "standard",
        };
        let width = match style {
            "long" => String::new(),
            style => format!("-{style}"),
        };
        let pattern = |place: &str| {
            data.text(&format!("{name}{width}/{place}"))
                .unwrap_or("{0}, {1}")
                .to_string()
        };
        Ok(ListFormat {
            two: pattern("2"),
            start: pattern("start"),
            middle: pattern("middle"),
            end: pattern("end"),
            locale,
            kind,
            style,
        })
    }

    pub(crate) fn resolved(&self) -> Value {
        Value::object(vec![
            ("locale", Value::text(self.locale.tag())),
            ("type", Value::text(self.kind)),
            ("style", Value::text(self.style)),
        ])
    }

    /// The parts of a list whose items are parts themselves.
    pub(crate) fn join(&self, items: Vec<Vec<Part>>) -> Vec<Part> {
        let count = items.len();
        // What stands before the first item, the last text first.
        let mut before_all: Vec<Part> = Vec::new();
        let mut parts: Vec<Part> = Vec::new();
        for (at, item) in items.into_iter().enumerate() {
            if at == 0 {
                parts = item;
                continue;
            }
            let is_last = at + 1 == count;
            let pattern = match at {
                1 if is_last => &self.two,
                1 => &self.start,
                _ if is_last => &self.end,
                _ => &self.middle,
            };
            let changed = is_last.then(|| self.before(pattern, &text_of(&item)));
            let pattern = changed.flatten().unwrap_or(pattern);
            let (before, rest) = pattern.split_once("{0}").unwrap_or(("", pattern));
            let (between, after) = rest.split_once("{1}").unwrap_or((rest, ""));
            if !before.is_empty() {
                before_all.push(Part::literal(before));
            }
            parts.push(Part::literal(between));
            parts.extend(item);
            if !after.is_empty() {
                parts.push(Part::literal(after));
            }
        }
        joined(before_all.into_iter().rev().chain(parts).collect())
    }

    /// The pattern before the last item, where it is not `pattern`: Spanish and Hebrew change
    /// their "and" and "or" by the sound that follows.
    fn before(&self, pattern: &str, last: &str) -> Option<&'static str> {
        let last: String = last.chars().take(3).collect::<String>().to_lowercase();
        let starts = |starts: &[&str]| starts.iter().any(|start| last.starts_with(start));
        match (self.locale.language.as_str(), pattern) {
            ("es", "{0} y {1}") if starts(&["i", "hi"]) && !starts(&["hia", "hie"]) => {
                Some("{0} e {1}")
            }
            ("es", "{0} o {1}") if starts(&["o", "ho", "8", "11 "]) || last == "11" => {
                Some("{0} u {1}")
            }
            ("he", "{0} \u{5d5}{1}")
                if last.chars().next().is_some_and(|letter| !is_hebrew(letter)) =>
            {
                Some("{0} \u{5d5}-{1}")
            }
            _ => None,
        }
    }

    fn parts(&self, items: &Value) -> Result<Vec<Part>, Error> {
        let element = |text: &str| vec![Part::new("element", text)];
        let items = match items {
            Value::Undefined => return Ok(Vec::new()),
            Value::List(items) => items
                .iter()
                .map(|item| match item {
                    Value::Text(text) => Ok(element(text)),
                    other => Err(Error::type_error(format!(
                        "Iterable yielded {} which is not a string",
                        other.to_text()
                    ))),
                })
                .collect::<Result<Vec<_>, Error>>()?,
            Value::Text(text) => text
                .chars()
                .map(|letter| element(letter.encode_utf8(&mut [0; 4])))
                .collect(),
            other => {
                return Err(Error::type_error(format!(
                    "{} is not iterable (cannot read property Symbol(Symbol.iterator))",
                    other.with_kind()
                )))
            }
        };
        Ok(self.join(items))
    }

    pub(crate) fn format(&self, items: &Value) -> Result<String, Error> {
        Ok(text_of(&self.parts(items)?))
    }

    pub(crate) fn format_to_parts(&self, items: &Value) -> Result<Value, Error> {
        Ok(parts_value(&self.parts(items)?))
    }
}

fn is_hebrew(letter: char) -> bool {
    matches!(letter, '\u{591}'..='\u{5f4}' | '\u{fb1d}'..='\u{fb4f}')
}
