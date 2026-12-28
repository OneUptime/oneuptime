//! `Intl` for customers' scripts, as Node.js has it: dates, numbers, lists, names and order, for
//! every language of the Unicode CLDR.
//!
//! Customers wrote their scripts for Node.js, where `date.toLocaleString("de-DE", {timeZone:
//! "Europe/Berlin"})` and all of `Intl` answer from ICU's data. This crate answers the same from
//! the same data (`data/`, copied out of Node.js by `Scripts/I18n/MakeIntlData.js`, the Unicode
//! CLDR's and under its licence, `data/LICENSE`). The dates and numbers OneUptime itself writes, in
//! the languages of the Dashboard, are `ou_i18n::intl`.

mod calendar;
mod collator;
mod data;
mod date_range;
mod date_time;
mod decimal;
mod digits;
mod display_names;
mod duration;
mod letter_case;
mod list;
mod locale;
mod locale_object;
mod number;
mod number_names;
mod number_pattern;
mod number_range;
mod numerals;
mod options;
mod pattern;
mod plural;
mod plural_rules;
mod relative_time;
mod rounding;
mod segmenter;
mod shared;
mod value;
mod zone;

pub use segmenter::{Segment, Segments};
pub use value::{Error, ErrorKind, Value};

use collator::Collator;
use date_time::{DateMethod, DateTimeFormat};
use display_names::DisplayNames;
use duration::DurationFormat;
use list::ListFormat;
use locale::Locale;
use number::NumberFormat;
use plural_rules::PluralRules;
use relative_time::RelativeTimeFormat;
use segmenter::Segmenter;

/// A service of `Intl`, made for a language and its options.
#[derive(Debug)]
pub struct Formatter {
    service: Service,
}

#[derive(Debug)]
enum Service {
    Date(Box<DateTimeFormat>),
    Number(Box<NumberFormat>),
    Plural(Box<PluralRules>),
    RelativeTime(Box<RelativeTimeFormat>),
    List(Box<ListFormat>),
    Names(Box<DisplayNames>),
    Duration(Box<DurationFormat>),
    Collator(Box<Collator>),
    Segmenter(Box<Segmenter>),
    Locale(Box<Locale>),
}

impl Formatter {
    /// `new Intl.<service>(locales, options)`
    pub fn new(service: &str, locales: &Value, options: &Value) -> Result<Formatter, Error> {
        Formatter::for_method(&format!("Intl.{service}"), locales, options).unwrap_or_else(|| {
            Err(Error::type_error(format!(
                "Intl.{service} is not a constructor"
            )))
        })
    }

    /// The formatter behind a method such as `Date.prototype.toLocaleString`, whose `format`
    /// writes what the method answers; none where there is no such method.
    pub fn for_method(
        name: &str,
        locales: &Value,
        options: &Value,
    ) -> Option<Result<Formatter, Error>> {
        let service =
            if let Some(method) = DateMethod::named(name) {
                DateTimeFormat::new(method, locales, options)
                    .map(|format| Service::Date(format.into()))
            } else {
                match name {
                    "Intl.NumberFormat" => number_format("Intl.NumberFormat", locales, options),
                    "Number.prototype.toLocaleString" => {
                        number_format("Number.prototype.toLocaleString", locales, options)
                    }
                    "BigInt.prototype.toLocaleString" => {
                        number_format("BigInt.prototype.toLocaleString", locales, options)
                    }
                    "Intl.PluralRules" => PluralRules::new(locales, options)
                        .map(|rules| Service::Plural(rules.into())),
                    "Intl.RelativeTimeFormat" => RelativeTimeFormat::new(locales, options)
                        .map(|format| Service::RelativeTime(format.into())),
                    "Intl.ListFormat" => {
                        ListFormat::new(locales, options).map(|format| Service::List(format.into()))
                    }
                    "Intl.DurationFormat" => DurationFormat::new(locales, options)
                        .map(|format| Service::Duration(format.into())),
                    "Intl.Collator" => collator("Intl.Collator", locales, options),
                    "String.prototype.localeCompare" => {
                        collator("String.prototype.localeCompare", locales, options)
                    }
                    "Intl.Segmenter" => Segmenter::new(locales, options)
                        .map(|format| Service::Segmenter(format.into())),
                    "Intl.Locale" => {
                        locale_object::new(locales, options).map(|tag| Service::Locale(tag.into()))
                    }
                    "Intl.DisplayNames" => DisplayNames::new(locales, options)
                        .map(|names| Service::Names(names.into())),
                    _ => return None,
                }
            };
        Some(service.map(|service| Formatter { service }))
    }

    /// The pieces an `Intl.Segmenter` cuts `text` into; none for other formatters.
    pub fn segments<'a>(&self, text: &'a str) -> Option<Segments<'a>> {
        match &self.service {
            Service::Segmenter(segmenter) => Some(segmenter.segments(text)),
            _ => None,
        }
    }

    /// The order of two texts for an `Intl.Collator`: -1, 0 or 1; none for other formatters.
    pub fn compare(&self, first: &str, second: &str) -> Option<f64> {
        match &self.service {
            Service::Collator(collator) => Some(collator.compare(first, second)),
            _ => None,
        }
    }

    /// The answer of its method `name`. An `Intl.Segmenter` and an `Intl.Collator` have methods of
    /// their own for their work, [`Self::segments`] and [`Self::compare`].
    pub fn call(&self, name: &str, arguments: &[Value]) -> Result<Value, Error> {
        let first = arguments.first().unwrap_or(&Value::Undefined);
        let second = arguments.get(1).unwrap_or(&Value::Undefined);
        match &self.service {
            Service::Date(format) => match name {
                "resolvedOptions" => Ok(format.resolved()),
                "format" => format.format(first.to_number()).map(Value::Text),
                "formatToParts" => format.format_to_parts(first.to_number()),
                "formatRange" => format.format_range(first, second).map(Value::Text),
                "formatRangeToParts" => format.format_range_to_parts(first, second),
                _ => Err(no_method(name)),
            },
            Service::Number(format) => match name {
                "resolvedOptions" => Ok(format.resolved()),
                "format" => Ok(Value::Text(format.format(first))),
                "formatToParts" => Ok(format.format_to_parts(first)),
                "formatRange" => format.format_range(first, second).map(Value::Text),
                "formatRangeToParts" => format.format_range_to_parts(first, second),
                _ => Err(no_method(name)),
            },
            Service::Plural(rules) => match name {
                "resolvedOptions" => Ok(rules.resolved()),
                "select" => rules.select(first).map(Value::text),
                "selectRange" => rules.select_range(first, second).map(Value::text),
                _ => Err(no_method(name)),
            },
            Service::RelativeTime(format) => match name {
                "resolvedOptions" => Ok(format.resolved()),
                "format" => format.format(first, second).map(Value::Text),
                "formatToParts" => format.format_to_parts(first, second),
                _ => Err(no_method(name)),
            },
            Service::List(format) => match name {
                "resolvedOptions" => Ok(format.resolved()),
                "format" => format.format(first).map(Value::Text),
                "formatToParts" => format.format_to_parts(first),
                _ => Err(no_method(name)),
            },
            Service::Names(names) => match name {
                "resolvedOptions" => Ok(names.resolved()),
                "of" => names.of(first),
                _ => Err(no_method(name)),
            },
            Service::Duration(format) => match name {
                "resolvedOptions" => Ok(format.resolved()),
                "format" => format.format(first).map(Value::Text),
                "formatToParts" => format.format_to_parts(first),
                _ => Err(no_method(name)),
            },
            Service::Collator(collator) => match name {
                "resolvedOptions" => Ok(collator.resolved()),
                _ => Err(no_method(name)),
            },
            Service::Segmenter(segmenter) => match name {
                "resolvedOptions" => Ok(segmenter.resolved()),
                _ => Err(no_method(name)),
            },
            Service::Locale(locale) => locale_object::property(locale, name),
        }
    }
}

fn number_format(method: &'static str, locales: &Value, options: &Value) -> Result<Service, Error> {
    NumberFormat::new(method, locales, options).map(|format| Service::Number(format.into()))
}

fn collator(method: &'static str, locales: &Value, options: &Value) -> Result<Service, Error> {
    Collator::new(method, locales, options).map(|collator| Service::Collator(collator.into()))
}

fn no_method(name: &str) -> Error {
    Error::type_error(format!("{name} is not a function"))
}

/// `Intl.supportedValuesOf(key)`
pub fn supported_values_of(key: &Value) -> Result<Value, Error> {
    display_names::supported_values_of(key)
}

/// `Intl.getCanonicalLocales(locales)`
pub fn canonical_locales(locales: &Value) -> Result<Value, Error> {
    locale_object::canonical_locales(locales)
}

/// `Intl.<service>.supportedLocalesOf(locales, options)`
pub fn supported_locales_of(
    service: &str,
    locales: &Value,
    options: &Value,
) -> Result<Value, Error> {
    locale_object::supported_locales_of(service, locales, options)
}

/// `text.toLocaleUpperCase(locales)`
pub fn upper_case(text: &str, locales: &Value) -> Result<String, Error> {
    letter_case::upper(text, locales)
}

/// `text.toLocaleLowerCase(locales)`
pub fn lower_case(text: &str, locales: &Value) -> Result<String, Error> {
    letter_case::lower(text, locales)
}

/// Writes `text.normalize(form)` to `out`, whose own errors end it. False where there is no such
/// form.
pub fn normalize(
    text: &str,
    form: &str,
    out: &mut impl std::fmt::Write,
) -> Result<bool, std::fmt::Error> {
    use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
    match form {
        "NFC" => ComposingNormalizerBorrowed::new_nfc().normalize_to(text, out)?,
        "NFKC" => ComposingNormalizerBorrowed::new_nfkc().normalize_to(text, out)?,
        "NFD" => DecomposingNormalizerBorrowed::new_nfd().normalize_to(text, out)?,
        "NFKD" => DecomposingNormalizerBorrowed::new_nfkd().normalize_to(text, out)?,
        _ => return Ok(false),
    }
    Ok(true)
}
