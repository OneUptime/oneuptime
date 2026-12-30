//! `Intl.Collator` and `localeCompare`: the order of texts in a language.

use std::cmp::Ordering;

use icu_collator::options::{AlternateHandling, CaseLevel, CollatorOptions, MaxVariable, Strength};
use icu_collator::preferences::{CollationCaseFirst, CollationNumericOrdering};
use icu_collator::{CollatorBorrowed, CollatorPreferences};

use crate::locale::{requested, resolve, Locale};
use crate::options::Options;
use crate::shared::shared;
use crate::value::{Error, Value};

pub(crate) struct Collator {
    locale: Locale,
    usage: &'static str,
    sensitivity: &'static str,
    ignores_punctuation: bool,
    collation: String,
    is_numeric: bool,
    case_first: &'static str,
    order: CollatorBorrowed<'static>,
}

impl std::fmt::Debug for Collator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Collator")
            .field("locale", &self.locale)
            .field("sensitivity", &self.sensitivity)
            .finish_non_exhaustive()
    }
}

impl Collator {
    pub(crate) fn new(
        service: &'static str,
        locales: &Value,
        options: &Value,
    ) -> Result<Collator, Error> {
        let requested = requested(locales)?;
        let options = Options::required(service, options)?;
        let usage = options
            .one_of("usage", &["sort", "search"])?
            .unwrap_or("sort");
        options.check_matcher()?;
        let asked = options.key_type("collation")?;
        let numeric = options.bool("numeric");
        let case_first = options.one_of("caseFirst", &["upper", "lower", "false"])?;

        let mut locale = resolve("Collator", &requested);
        let settings = std::mem::take(&mut locale.keywords);
        let setting = |name: &str| {
            settings
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        let known = collations(&locale);
        let is_known = |name: &str| known.contains(&name) && usage == "sort";
        let asked = asked.filter(|name| is_known(name));
        let tagged = setting("co").filter(|name| is_known(name));
        let collation = asked.clone().or_else(|| tagged.map(str::to_string));
        // An option that says something else than the tag takes the tag's away.
        if let Some(collation) = &collation {
            if tagged.is_none_or(|tagged| tagged == collation) {
                locale.set_keyword("co", collation);
            }
        }
        let is_numeric = numeric.unwrap_or_else(|| setting("kn") == Some(""));
        if setting("kn").is_some()
            && numeric.is_none_or(|given| given == (setting("kn") == Some("")))
        {
            locale.set_keyword("kn", if is_numeric { "" } else { "false" });
        }
        let tagged_case = setting("kf").and_then(|value| {
            ["upper", "lower", "false"]
                .into_iter()
                .find(|name| *name == value)
        });
        if let Some(tagged) = tagged_case.filter(|tagged| case_first.is_none_or(|c| c == *tagged)) {
            locale.set_keyword("kf", tagged);
        }
        // The habits of a language belong to its usual order.
        let is_usual = usage == "sort" && collation.is_none();
        let usual_case = if is_usual && matches!(locale.language.as_str(), "da" | "mt") {
            "upper"
        } else {
            "false"
        };
        let case_first = case_first.or(tagged_case).unwrap_or(usual_case);

        let sensitivity = options
            .one_of("sensitivity", &["base", "accent", "case", "variant"])?
            .unwrap_or("variant");
        let ignores_punctuation = options
            .bool("ignorePunctuation")
            .unwrap_or(is_usual && locale.language == "th");

        let (tag, order) = if usage == "search" {
            order_for_search(&locale)
        } else {
            (locale.base(), collation.as_deref())
        };
        let mut preferences = CollatorPreferences::from(&data_locale(&tag, order));
        preferences.numeric_ordering = Some(if is_numeric {
            CollationNumericOrdering::True
        } else {
            CollationNumericOrdering::False
        });
        preferences.case_first = Some(match case_first {
            "upper" => CollationCaseFirst::Upper,
            "lower" => CollationCaseFirst::Lower,
            _ => CollationCaseFirst::False,
        });
        let mut rules = CollatorOptions::default();
        rules.strength = Some(match sensitivity {
            "base" | "case" => Strength::Primary,
            "accent" => Strength::Secondary,
            _ => Strength::Tertiary,
        });
        rules.case_level = Some(if sensitivity == "case" {
            CaseLevel::On
        } else {
            CaseLevel::Off
        });
        rules.alternate_handling = Some(if ignores_punctuation {
            AlternateHandling::Shifted
        } else {
            AlternateHandling::NonIgnorable
        });
        rules.max_variable = Some(MaxVariable::Punctuation);
        let order = icu_collator::Collator::try_new(preferences, rules)
            .map_err(|_| Error::new("Internal error. Icu error."))?;
        let usual_order = if usage == "search" {
            "default"
        } else {
            usual_collation(&locale)
        };
        Ok(Collator {
            collation: collation.unwrap_or_else(|| usual_order.to_string()),
            locale,
            usage,
            sensitivity,
            ignores_punctuation,
            is_numeric,
            case_first,
            order,
        })
    }

    pub(crate) fn resolved(&self) -> Value {
        Value::object(vec![
            ("locale", Value::text(self.locale.tag())),
            ("usage", Value::text(self.usage)),
            ("sensitivity", Value::text(self.sensitivity)),
            ("ignorePunctuation", Value::Bool(self.ignores_punctuation)),
            ("collation", Value::text(&self.collation)),
            ("numeric", Value::Bool(self.is_numeric)),
            ("caseFirst", Value::text(self.case_first)),
        ])
    }

    /// -1, 0 or 1.
    pub(crate) fn compare(&self, first: &str, second: &str) -> f64 {
        match self.order.compare(first, second) {
            Ordering::Less => -1.0,
            Ordering::Equal => 0.0,
            Ordering::Greater => 1.0,
        }
    }
}

/// The language and the order that texts are searched with: German takes "ä" for "ae", the
/// languages with letters of their own keep them apart, for all others "é" is an "e".
fn order_for_search(locale: &Locale) -> (String, Option<&'static str>) {
    let keeps_its_order = match locale.language.as_str() {
        "de" => return (locale.base(), Some("phonebk")),
        "sr" => locale.maximized().script.as_deref() == Some("Latn"),
        language => matches!(
            language,
            "az" | "bs"
                | "ca"
                | "da"
                | "es"
                | "fi"
                | "fo"
                | "gl"
                | "hr"
                | "is"
                | "kl"
                | "ko"
                | "nb"
                | "nn"
                | "no"
                | "se"
                | "sk"
                | "smn"
                | "sv"
                | "tr"
        ),
    };
    let tag = if keeps_its_order {
        locale.base()
    } else {
        "und".to_string()
    };
    (tag, None)
}

/// The language as the crate of the order's data reads it.
fn data_locale(tag: &str, collation: Option<&str>) -> icu_locale_core::Locale {
    let tag = match collation {
        Some(collation) => format!("{tag}-u-co-{collation}"),
        None => tag.to_string(),
    };
    icu_locale_core::Locale::try_from_str(&tag).unwrap_or(icu_locale_core::Locale::UNKNOWN)
}

/// The orders a language has besides its usual one.
pub(crate) fn collations(locale: &Locale) -> Vec<&'static str> {
    let known = &shared().collations;
    let mut tag = locale.base();
    loop {
        if let Some(names) = known.get(&tag) {
            return names.split(' ').collect();
        }
        match tag.rsplit_once('-') {
            Some((shorter, _)) => tag = shorter.to_string(),
            None => break,
        }
    }
    known
        .get("root")
        .map(|names| names.split(' ').collect())
        .unwrap_or_default()
}

/// The name of a language's usual order. Only the Chinese ones have a name.
fn usual_collation(locale: &Locale) -> &'static str {
    if locale.language != "zh" {
        return "default";
    }
    match locale.maximized().script.as_deref() {
        Some("Hant") => "stroke",
        _ => "pinyin",
    }
}
