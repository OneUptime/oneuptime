//! `Intl.RelativeTimeFormat`: "in 3 days", "yesterday".

use crate::data::{Bundles, Topic};
use crate::locale::{numbering, requested, resolve, Locale};
use crate::number::NumberFormat;
use crate::options::Options;
use crate::plural::FORMS;
use crate::value::{Error, Part, Value};

const SERVICE: &str = "Intl.RelativeTimeFormat";

const UNITS: [&str; 8] = [
    "second", "minute", "hour", "day", "week", "month", "quarter", "year",
];

#[derive(Debug)]
pub(crate) struct RelativeTimeFormat {
    locale: Locale,
    numbering: String,
    style: &'static str,
    /// Whether "yesterday" stands for "1 day ago".
    has_words: bool,
    numbers: NumberFormat,
    fields: Bundles,
}

impl RelativeTimeFormat {
    pub(crate) fn new(locales: &Value, options: &Value) -> Result<RelativeTimeFormat, Error> {
        let requested = requested(locales)?;
        let options = Options::required(SERVICE, options)?;
        options.check_matcher()?;
        let asked = options.key_type("numberingSystem")?;
        let mut locale = resolve("RelativeTimeFormat", &requested);
        let settings = std::mem::take(&mut locale.keywords);
        let data_name = locale.data_name();
        let data = Bundles::open(Topic::Numbers, &data_name)?;
        let numbering = numbering(asked, &settings, &mut locale, &data);
        let style = options
            .one_of("style", &["long", "short", "narrow"])?
            .unwrap_or("long");
        let has_words = options.one_of("numeric", &["always", "auto"])? == Some("auto");
        let numbers = NumberFormat::plain(&locale, &numbering)?;
        Ok(RelativeTimeFormat {
            fields: Bundles::open(Topic::Fields, &data_name)?,
            locale,
            numbering,
            style,
            has_words,
            numbers,
        })
    }

    pub(crate) fn resolved(&self) -> Value {
        let numeric = if self.has_words { "auto" } else { "always" };
        Value::object(vec![
            ("locale", Value::text(self.locale.tag())),
            ("style", Value::text(self.style)),
            ("numeric", Value::text(numeric)),
            ("numberingSystem", Value::text(&self.numbering)),
        ])
    }

    /// The parts of a time, and the name of its unit.
    fn parts(
        &self,
        method: &str,
        number: &Value,
        unit: &Value,
    ) -> Result<(Vec<Part>, &'static str), Error> {
        if matches!(number, Value::BigInt(_)) {
            return Err(Error::type_error(
                "Cannot convert a BigInt value to a number",
            ));
        }
        let number = number.to_number();
        let unit = unit.to_text();
        let known = UNITS
            .into_iter()
            .find(|known| {
                unit.strip_prefix(known)
                    .is_some_and(|rest| matches!(rest, "" | "s"))
            })
            .ok_or_else(|| {
                Error::range(format!(
                    "Invalid unit argument for {SERVICE}.prototype.{method}() '{unit}'"
                ))
            })?;
        if !number.is_finite() {
            return Err(Error::range(format!(
                "Value need to be finite number for {SERVICE}.prototype.{method}()"
            )));
        }
        if let Some(word) = self.word(number, known).filter(|_| self.has_words) {
            return Ok((vec![Part::literal(word)], known));
        }
        let direction = if number.is_sign_negative() {
            "past"
        } else {
            "future"
        };
        let (written, form) = self.numbers.parts_and_form(number.abs());
        let pattern = self
            .pattern(known, direction, form)
            .or_else(|| self.pattern(known, direction, "other"))
            .unwrap_or("{0}");
        let Some((before, after)) = pattern.split_once("{0}") else {
            return Ok((vec![Part::literal(pattern)], known));
        };
        let mut parts = vec![Part::literal(before)];
        parts.extend(written);
        parts.push(Part::literal(after));
        parts.retain(|part| !part.value.is_empty());
        Ok((parts, known))
    }

    /// "yesterday", where the language has a word for that many units.
    fn word(&self, number: f64, unit: &str) -> Option<&str> {
        let hundredths = (number * 100.0).round();
        let place = [-200.0, -100.0, 0.0, 100.0, 200.0]
            .iter()
            .position(|known| *known == hundredths)?;
        let name = ["-2", "-1", "0", "1", "2"].get(place)?;
        self.of_styles(unit, &format!("relative/{name}"))
    }

    fn pattern(&self, unit: &str, direction: &str, form: &str) -> Option<&str> {
        debug_assert!(FORMS.contains(&form));
        self.of_styles(unit, &format!("relativeTime/{direction}/{form}"))
    }

    /// The entry of the style, or of the next longer one that has it.
    fn of_styles(&self, unit: &str, path: &str) -> Option<&str> {
        let styles: &[&str] = match self.style {
            "narrow" => &["-narrow", "-short", ""],
            "short" => &["-short", ""],
            _ => &[""],
        };
        styles
            .iter()
            .find_map(|style| self.fields.text(&format!("{unit}{style}/{path}")))
    }

    pub(crate) fn format(&self, number: &Value, unit: &Value) -> Result<String, Error> {
        let (parts, _) = self.parts("format", number, unit)?;
        Ok(crate::value::text_of(&parts))
    }

    pub(crate) fn format_to_parts(&self, number: &Value, unit: &Value) -> Result<Value, Error> {
        let (parts, unit) = self.parts("formatToParts", number, unit)?;
        Ok(Value::List(
            parts
                .into_iter()
                .map(|part| {
                    let mut entries = vec![
                        ("type", Value::text(part.kind)),
                        ("value", Value::text(part.value)),
                    ];
                    if part.kind != "literal" {
                        entries.push(("unit", Value::text(unit)));
                    }
                    Value::object(entries)
                })
                .collect(),
        ))
    }
}
