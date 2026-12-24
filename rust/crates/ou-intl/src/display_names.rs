//! `Intl.DisplayNames`: what a language calls languages, regions, scripts, currencies, calendars
//! and the fields of a date.

use crate::data::{Bundles, Topic};
use crate::locale::{requested, resolve, Locale};
use crate::options::Options;
use crate::shared::shared;
use crate::value::{Error, Value};

const SERVICE: &str = "Intl.DisplayNames";

/// The names of a date's fields, and those the data has for them.
const FIELDS: [(&str, &str); 12] = [
    ("era", "era"),
    ("year", "year"),
    ("quarter", "quarter"),
    ("month", "month"),
    ("weekOfYear", "week"),
    ("weekday", "weekday"),
    ("day", "day"),
    ("dayPeriod", "dayperiod"),
    ("hour", "hour"),
    ("minute", "minute"),
    ("second", "second"),
    ("timeZoneName", "zone"),
];

#[derive(Debug)]
pub(crate) struct DisplayNames {
    locale: Locale,
    style: &'static str,
    kind: &'static str,
    /// Whether a code without a name is its own name.
    falls_back: bool,
    /// Whether "en-US" is "American English", not "English (United States)".
    has_dialects: bool,
    data: Bundles,
    regions: Bundles,
}

impl DisplayNames {
    pub(crate) fn new(locales: &Value, options: &Value) -> Result<DisplayNames, Error> {
        if !options.is_object() {
            return Err(Error::type_error("invalid_argument"));
        }
        let requested = requested(locales)?;
        let options = Options::object(SERVICE, options)?;
        options.check_matcher()?;
        let style = options
            .one_of("style", &["narrow", "short", "long"])?
            .unwrap_or("long");
        let kind = options
            .one_of(
                "type",
                &[
                    "language",
                    "region",
                    "script",
                    "currency",
                    "calendar",
                    "dateTimeField",
                ],
            )?
            .ok_or_else(|| Error::type_error("invalid_argument"))?;
        let falls_back = options.one_of("fallback", &["code", "none"])? != Some("none");
        let has_dialects =
            options.one_of("languageDisplay", &["dialect", "standard"])? != Some("standard");
        let locale = resolve("DisplayNames", &requested).without_settings();
        let name = locale.data_name();
        let topic = match kind {
            "currency" => Topic::Currencies,
            "dateTimeField" => Topic::Fields,
            _ => Topic::Languages,
        };
        Ok(DisplayNames {
            data: Bundles::open(topic, &name)?,
            regions: Bundles::open(Topic::Regions, &name)?,
            locale,
            style,
            kind,
            falls_back,
            has_dialects,
        })
    }

    pub(crate) fn resolved(&self) -> Value {
        let fallback = if self.falls_back { "code" } else { "none" };
        let mut entries = vec![
            ("locale", Value::text(self.locale.tag())),
            ("style", Value::text(self.style)),
            ("type", Value::text(self.kind)),
            ("fallback", Value::text(fallback)),
        ];
        if self.kind == "language" {
            let display = if self.has_dialects {
                "dialect"
            } else {
                "standard"
            };
            entries.push(("languageDisplay", Value::text(display)));
        }
        Value::object(entries)
    }

    /// The name of a code; `undefined` where there is none and none is wanted.
    pub(crate) fn of(&self, code: &Value) -> Result<Value, Error> {
        let code = code.to_text();
        let invalid = || Error::range("invalid_argument");
        let is_long = |least: usize, most: usize| (least..=most).contains(&code.len());
        let is_alphabetic = code.bytes().all(|byte| byte.is_ascii_alphabetic());
        let is_number = code.bytes().all(|byte| byte.is_ascii_digit());
        let (name, code) = match self.kind {
            "language" => {
                let locale = Locale::parse(&code)
                    .filter(|locale| {
                        locale.keywords.is_empty() && locale.tag().len() >= locale.language.len()
                    })
                    .filter(|_| !code.eq_ignore_ascii_case("root") && !code.contains("-u-"))
                    .ok_or_else(invalid)?;
                (self.language(&locale), locale.tag())
            }
            "region" => {
                if !(is_long(2, 2) && is_alphabetic || is_long(3, 3) && is_number) {
                    return Err(invalid());
                }
                (self.region(&code), code)
            }
            "script" => {
                if !(is_long(4, 4) && is_alphabetic) {
                    return Err(invalid());
                }
                (self.script(&code), code)
            }
            "currency" => {
                if !(is_long(3, 3) && is_alphabetic) {
                    return Err(invalid());
                }
                let code = code.to_uppercase();
                (self.entry(&format!("names/{code}")), code)
            }
            "calendar" => {
                let is_valid = code.split('-').all(|part| {
                    (3..=8).contains(&part.len())
                        && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
                });
                if !is_valid {
                    return Err(invalid());
                }
                let name = match code.as_str() {
                    "gregory" => "gregorian",
                    "ethioaa" => "ethiopic-amete-alem",
                    code => code,
                };
                (self.entry(&format!("Types/calendar/{name}")), code)
            }
            _ => {
                let (_, name) = FIELDS
                    .iter()
                    .find(|(field, _)| *field == code)
                    .ok_or_else(invalid)?;
                let width = match self.style {
                    "long" => String::new(),
                    style => format!("-{style}"),
                };
                (self.entry(&format!("{name}{width}/dn")), code)
            }
        };
        Ok(match name {
            Some(name) => Value::Text(name),
            None if self.falls_back => Value::Text(code),
            None => Value::Undefined,
        })
    }

    fn entry(&self, path: &str) -> Option<String> {
        self.data.text(path).map(str::to_string)
    }

    fn is_short(&self) -> bool {
        self.style != "long"
    }

    /// The entry of the short names, where such are wanted, else of the long ones.
    fn of_widths(&self, data: &Bundles, table: &str, code: &str) -> Option<String> {
        let short = self
            .is_short()
            .then(|| data.text(&format!("{table}%short/{code}")))
            .flatten();
        short
            .or_else(|| data.text(&format!("{table}/{code}")))
            .map(str::to_string)
    }

    fn region(&self, code: &str) -> Option<String> {
        self.of_widths(&self.regions, "Countries", code)
    }

    fn script(&self, code: &str) -> Option<String> {
        self.of_widths(&self.data, "Scripts", code)
    }

    /// `LocaleDisplayNamesImpl::localeDisplayName`
    fn language(&self, locale: &Locale) -> Option<String> {
        let name = |code: &str| self.of_widths(&self.data, "Languages", code);
        let language = if locale.language == "und" {
            "root"
        } else {
            &locale.language
        };
        let mut script = locale.script.as_deref();
        let mut region = locale.region.as_deref();
        let mut found = None;
        if self.has_dialects {
            if let (Some(one), Some(two)) = (script, region) {
                found = name(&format!("{language}_{one}_{two}"));
                if found.is_some() {
                    (script, region) = (None, None);
                }
            }
            // "Simplified Chinese" and "American English" have only one of the two.
            if let (Some(one), None) = (script, region) {
                found = name(&format!("{language}_{one}"));
                if found.is_some() {
                    script = None;
                }
            } else if let (None, Some(two)) = (script, region) {
                found = name(&format!("{language}_{two}"));
                if found.is_some() {
                    region = None;
                }
            }
        }
        let found = found.or_else(|| name(language));
        if found.is_none() && !self.falls_back {
            return None;
        }
        let mut rest: Vec<String> = Vec::new();
        let or_code = |name: Option<String>, code: &str| {
            name.or_else(|| self.falls_back.then(|| code.to_string()))
        };
        if let Some(code) = script {
            rest.push(or_code(self.script(code), code)?);
        }
        if let Some(code) = region {
            rest.push(or_code(self.region(code), code)?);
        }
        for variant in &locale.variants {
            let code = variant.to_uppercase();
            let known = self.entry(&format!("Variants/{code}"));
            rest.push(or_code(known, &code)?);
        }
        let found = found.unwrap_or_else(|| language.to_string());
        if rest.is_empty() {
            return Some(found);
        }
        let pattern = |name: &str, usual: &str| {
            self.entry(&format!("localeDisplayPattern/{name}"))
                .unwrap_or_else(|| usual.to_string())
        };
        let separator = pattern("separator", "{0}, {1}");
        let whole = pattern("pattern", "{0} ({1})");
        let (open, close, inner) = if whole.contains('\u{ff08}') {
            ('\u{ff08}', '\u{ff09}', ['\u{ff3b}', '\u{ff3d}'])
        } else {
            ('(', ')', ['[', ']'])
        };
        let mut rest = rest.into_iter();
        let first = rest.next().unwrap_or_default();
        let rest = rest
            .fold(first, |list, item| {
                separator.replace("{0}", &list).replace("{1}", &item)
            })
            .replace(open, &inner[0].to_string())
            .replace(close, &inner[1].to_string());
        Some(whole.replace("{0}", &found).replace("{1}", &rest))
    }
}

/// `Intl.supportedValuesOf`
pub(crate) fn supported_values_of(key: &Value) -> Result<Value, Error> {
    let key = key.to_text();
    shared()
        .values
        .get(&key)
        .map(|values| Value::List(values.split(' ').map(Value::text).collect()))
        .ok_or_else(|| Error::range(format!("Invalid key : {key}")))
}
