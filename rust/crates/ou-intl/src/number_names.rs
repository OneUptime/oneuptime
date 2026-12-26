//! The words around numbers: units ("5 kilometers per hour") and the names of currencies ("5 US
//! dollars").

use crate::data::{Bundles, Topic};
use crate::number_pattern::Affixes;
use crate::plural::FORMS;
use crate::shared::shared;
use crate::value::{Error, Part};

/// A name with its forms.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Names {
    /// By the number's form ("one"): what stands around it, or what stands instead of it.
    forms: Vec<(&'static str, Named)>,
}

/// One form of a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Named {
    Around(Affixes),
    /// Some languages have a word for one and for two of a thing, without the number.
    Instead(Part),
}

impl Names {
    /// From a pattern by form ("one" → "{0} mile"), whose texts are parts of the kind `kind`.
    fn new(patterns: Vec<(&'static str, String)>, kind: &'static str) -> Names {
        Names {
            forms: patterns
                .into_iter()
                .map(|(form, pattern)| {
                    let named = match Affixes::around(&pattern, kind) {
                        Some(affixes) => Named::Around(affixes),
                        None => Named::Instead(Part::new(kind, pattern)),
                    };
                    (form, named)
                })
                .collect(),
        }
    }

    pub(crate) fn form(&self, form: &str) -> Option<&Named> {
        let find = |wanted: &str| self.forms.iter().find(|(name, _)| *name == wanted);
        find(form).or_else(|| find("other")).map(|(_, named)| named)
    }

    /// The names of the currency `code` in the language named `data_name`.
    pub(crate) fn of_currency(data_name: &str, code: &str) -> Result<Names, Error> {
        let data = Bundles::open(Topic::Currencies, data_name)?;
        let patterns = FORMS
            .into_iter()
            .filter_map(|form| {
                // Most languages have one pattern for all forms.
                let pattern = [form, "other"]
                    .into_iter()
                    .find_map(|form| data.text(&format!("patterns/{form}")))?;
                let name = data
                    .text(&format!("plurals/{code}/{form}"))
                    .or_else(|| data.text(&format!("plurals/{code}/other")))
                    .or_else(|| data.text(&format!("names/{code}")))
                    .unwrap_or(code);
                Some((form, pattern.replace("{1}", name)))
            })
            .collect();
        Ok(Names::new(patterns, "currency"))
    }

    /// The names of `unit` ("mile-per-hour"), `display` as the option `unitDisplay`.
    pub(crate) fn of_unit(data_name: &str, unit: &str, display: &str) -> Result<Names, Error> {
        let data = Bundles::open(Topic::Units, data_name)?;
        let width = match display {
            "long" => "units",
            "narrow" => "unitsNarrow",
            _ => "unitsShort",
        };
        if let Some(words) = UnitWords::find(&data, width, unit) {
            return Ok(Names::new(words.patterns(), "unit"));
        }
        let (first, second) = unit.split_once("-per-").unwrap_or((unit, ""));
        let first = UnitWords::find(&data, width, first);
        let second = UnitWords::find(&data, width, second);
        let (Some(first), Some(second)) = (first, second) else {
            return Err(Error::new("Internal error. Icu error."));
        };
        let per = match second.text("per") {
            Some(per) => per.to_string(),
            None => {
                let one = second
                    .text("one")
                    .or_else(|| second.text("other"))
                    .unwrap_or_default()
                    .replace("{0}", "");
                let one = one.trim_matches(|letter: char| {
                    letter.is_whitespace() || matches!(letter, '\u{200e}' | '\u{200f}')
                });
                data.text(&format!("{width}/compound/per"))
                    .unwrap_or("{0}/{1}")
                    .replace("{1}", one)
            }
        };
        let patterns = first
            .patterns()
            .into_iter()
            .map(|(form, pattern)| (form, per.replace("{0}", &pattern)))
            .collect();
        Ok(Names::new(patterns, "unit"))
    }
}

/// What a language has for a unit.
struct UnitWords<'a> {
    data: &'a Bundles,
    path: String,
}

impl<'a> UnitWords<'a> {
    fn find(data: &'a Bundles, width: &str, unit: &str) -> Option<UnitWords<'a>> {
        // The units stand under the kind of thing they measure.
        const KINDS: [&str; 11] = [
            "angle",
            "area",
            "concentr",
            "consumption",
            "digital",
            "duration",
            "length",
            "mass",
            "speed",
            "temperature",
            "volume",
        ];
        KINDS.into_iter().find_map(|kind| {
            let path = format!("{width}/{kind}/{unit}");
            data.get(&path)
                .is_some()
                .then_some(UnitWords { data, path })
        })
    }

    fn text(&self, name: &str) -> Option<&'a str> {
        self.data.text(&format!("{}/{name}", self.path))
    }

    fn patterns(&self) -> Vec<(&'static str, String)> {
        FORMS
            .into_iter()
            .filter_map(|form| Some((form, self.text(form)?.to_string())))
            .collect()
    }
}

/// Whether ECMA-402 knows the unit: one of its 45, or one per another.
pub(crate) fn is_unit(unit: &str) -> bool {
    let is_simple = |name: &str| {
        shared()
            .values
            .get("unit")
            .is_some_and(|units| units.split(' ').any(|unit| unit == name))
    };
    match unit.split_once("-per-") {
        Some((first, second)) => is_simple(first) && is_simple(second),
        None => is_simple(unit),
    }
}
