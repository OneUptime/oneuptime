//! Server-side i18n across all 18 OneUptime locales (`en` + 17 translations),
//! matching `ServerTranslation.ts`, `Translator.ts`, `ReaderLanguage.ts`, and
//! `EmailLanguage.ts`.

pub mod countries;
pub mod dates;
pub mod figures;
pub mod intl;
pub mod node_dates;

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// Default fallback language (`en`).
pub const DEFAULT_LANGUAGE: &str = "en";
/// Maximum `Accept-Language` header bytes inspected (`MAX_ACCEPT_LANGUAGE_LENGTH`).
pub const MAX_ACCEPT_LANGUAGE_LENGTH: usize = 1024;
/// Maximum `Accept-Language` tags parsed (`MAX_ACCEPT_LANGUAGE_TAGS`).
pub const MAX_ACCEPT_LANGUAGE_TAGS: usize = 32;

/// All 18 server locale codes bundled in `rust/locales/`.
pub const SUPPORTED_LOCALES: &[&str] = &[
    "ar", "da", "de", "en", "es", "fa", "fr", "hi", "it", "ja", "ko", "nl", "no", "pt", "ru", "sv",
    "zh-CN", "zh-TW",
];

const LOCALE_BUNDLES: &[(&str, &str)] = &[
    ("ar", include_str!("../../../locales/ar.json")),
    ("da", include_str!("../../../locales/da.json")),
    ("de", include_str!("../../../locales/de.json")),
    ("en", include_str!("../../../locales/en.json")),
    ("es", include_str!("../../../locales/es.json")),
    ("fa", include_str!("../../../locales/fa.json")),
    ("fr", include_str!("../../../locales/fr.json")),
    ("hi", include_str!("../../../locales/hi.json")),
    ("it", include_str!("../../../locales/it.json")),
    ("ja", include_str!("../../../locales/ja.json")),
    ("ko", include_str!("../../../locales/ko.json")),
    ("nl", include_str!("../../../locales/nl.json")),
    ("no", include_str!("../../../locales/no.json")),
    ("pt", include_str!("../../../locales/pt.json")),
    ("ru", include_str!("../../../locales/ru.json")),
    ("sv", include_str!("../../../locales/sv.json")),
    ("zh-CN", include_str!("../../../locales/zh-CN.json")),
    ("zh-TW", include_str!("../../../locales/zh-TW.json")),
];

const SAME_AS_ENGLISH_JSON: &str = include_str!("../../../locales/SameAsEnglish.json");

struct LoadedLocales {
    dictionaries: HashMap<&'static str, HashMap<String, String>>,
    same_as_english: HashMap<String, Vec<String>>,
}

static LOADED_LOCALES: OnceLock<LoadedLocales> = OnceLock::new();

fn locales() -> &'static LoadedLocales {
    LOADED_LOCALES.get_or_init(|| {
        let mut dictionaries = HashMap::with_capacity(LOCALE_BUNDLES.len());
        for &(code, raw) in LOCALE_BUNDLES {
            let map: HashMap<String, String> = serde_json::from_str(raw).unwrap_or_default();
            dictionaries.insert(code, map);
        }
        let same_as_english: HashMap<String, Vec<String>> =
            serde_json::from_str(SAME_AS_ENGLISH_JSON).unwrap_or_default();
        LoadedLocales {
            dictionaries,
            same_as_english,
        }
    })
}

/// Returns `true` if `code` is a right-to-left language (`ar` or `fa`).
pub fn is_rtl_language(code: &str) -> bool {
    matches!(code, "ar" | "fa")
}

/// Normalizes a locale tag into a supported server locale code (or `None`),
/// matching `toSupportedLanguage` in `ReaderLanguage.ts`.
pub fn to_supported_language(code: &str) -> Option<&'static str> {
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.to_ascii_lowercase().replace('_', "-");
    if matches!(normalized.as_str(), "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant")
        || normalized.starts_with("zh-tw-")
        || normalized.starts_with("zh-hk-")
        || normalized.starts_with("zh-mo-")
        || normalized.starts_with("zh-hant-")
    {
        return Some("zh-TW");
    }
    if normalized == "zh" || normalized.starts_with("zh-") {
        return Some("zh-CN");
    }
    for &supported in SUPPORTED_LOCALES {
        if supported.eq_ignore_ascii_case(&normalized) {
            return Some(supported);
        }
    }
    let base = normalized.split('-').next().unwrap_or("");
    if matches!(base, "no" | "nb" | "nn") {
        return Some("no");
    }
    SUPPORTED_LOCALES
        .iter()
        .copied()
        .find(|&supported| supported.eq_ignore_ascii_case(base))
}

/// Normalizes a language tag, defaulting to `"en"` (`toReaderLanguage`).
pub fn to_reader_language(code: Option<&str>) -> &'static str {
    code.and_then(to_supported_language)
        .unwrap_or(DEFAULT_LANGUAGE)
}

/// Parses an HTTP `Accept-Language` header into the best supported server locale
/// (exact parity with `getReaderLanguageFromAcceptLanguage`).
pub fn from_accept_language(header: &str) -> Option<&'static str> {
    from_accept_language_among(header, |_| true)
}

/// The locale an `Accept-Language` header wants most of those `is_written_in` takes, for a text
/// that not every locale has.
pub fn from_accept_language_among(
    header: &str,
    is_written_in: impl Fn(&str) -> bool,
) -> Option<&'static str> {
    let bounded = if header.len() > MAX_ACCEPT_LANGUAGE_LENGTH {
        let mut end = MAX_ACCEPT_LANGUAGE_LENGTH;
        while end > 0 && !header.is_char_boundary(end) {
            end -= 1;
        }
        &header[..end]
    } else {
        header
    };

    let mut weighted: Vec<(&str, f64, usize)> = Vec::new();
    for (idx, part) in bounded
        .split(',')
        .take(MAX_ACCEPT_LANGUAGE_TAGS)
        .enumerate()
    {
        let mut pieces = part.split(';');
        let tag = pieces.next().unwrap_or("").trim();
        if tag.is_empty() || tag == "*" {
            continue;
        }
        let mut q = 1.0_f64;
        for param in pieces {
            let p = param.trim();
            if let Some(q_val) = p.strip_prefix("q=").or_else(|| p.strip_prefix("Q=")) {
                q = q_val.trim().parse::<f64>().unwrap_or(0.0);
                break;
            }
        }
        if !q.is_finite() || q <= 0.0 {
            continue;
        }
        weighted.push((tag, q.min(1.0), idx));
    }

    weighted.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.2.cmp(&b.2)));

    weighted
        .into_iter()
        .filter_map(|(tag, _, _)| to_supported_language(tag))
        .find(|language| is_written_in(language))
}

/// Server-side translator for a specific locale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerTranslator {
    language: &'static str,
    isolate_rtl_values: bool,
}

impl ServerTranslator {
    /// Creates a human-facing translator (`getServerTranslator`) with RTL FSI/PDI value isolation.
    pub fn for_reader(language: Option<&str>) -> Self {
        let lang = to_reader_language(language);
        Self {
            language: lang,
            isolate_rtl_values: is_rtl_language(lang),
        }
    }

    /// Creates a plain-text translator (`getCodeTextTranslator` / `getCallTranslator`) without RTL
    /// marks: for a code somebody copies, for a call, and for words that become a record's own text
    /// (`getRecordWordsTranslator`), which its people edit.
    pub fn plain(language: Option<&str>) -> Self {
        Self {
            language: to_reader_language(language),
            isolate_rtl_values: false,
        }
    }

    /// Returns the active normalized locale code.
    pub fn language(&self) -> &'static str {
        self.language
    }

    /// Returns the number of keys loaded in this locale's dictionary.
    pub fn key_count(&self) -> usize {
        locales()
            .dictionaries
            .get(self.language)
            .map_or(0, HashMap::len)
    }

    fn is_same_as_english(&self, key: &str) -> bool {
        locales()
            .same_as_english
            .get(self.language)
            .is_some_and(|list| list.iter().any(|k| k == key))
    }

    fn lookup(&self, key: &str) -> Option<&str> {
        let dict = locales().dictionaries.get(self.language)?;
        let val = dict
            .get(key)
            .map(String::as_str)
            .filter(|s| !s.is_empty())?;
        let is_valid =
            self.language == DEFAULT_LANGUAGE || val != key || self.is_same_as_english(key);
        is_valid.then_some(val)
    }

    /// Returns `true` if `key` has a non-fallback translation in this locale.
    pub fn has_translation(&self, key: &str) -> bool {
        self.language != DEFAULT_LANGUAGE && self.lookup(key).is_some()
    }

    /// Translates a static string key, falling back to `english` if untranslated.
    /// Untranslated English fallback strings keep English typography (`DEFAULT_LANGUAGE`),
    /// matching [`Self::translate_template`] and [`Self::translate_plural`].
    pub fn translate_text(&self, english: &str) -> String {
        match self.lookup(english) {
            Some(raw) => apply_typography(self.language, raw),
            None => apply_typography(DEFAULT_LANGUAGE, english),
        }
    }

    /// Translates a template with `{{ key }}` interpolation, all-or-nothing English fallback,
    /// and RTL FSI (`\u{2068}`) / PDI (`\u{2069}`) isolation for non-URL values.
    pub fn translate_template(&self, english: &str, values: &[(&str, &str)]) -> String {
        match self.lookup(english) {
            Some(found) => self.fill(found, self.language != DEFAULT_LANGUAGE, values),
            None => self.fill(english, false, values),
        }
    }

    /// `template` with its own words set as its language sets them, and then its values, each as
    /// it was written.
    fn fill(&self, template: &str, is_translated: bool, values: &[(&str, &str)]) -> String {
        let language = if is_translated {
            self.language
        } else {
            DEFAULT_LANGUAGE
        };
        fill_template(
            &apply_typography(language, template),
            values,
            self.isolate_rtl_values && is_translated,
        )
    }

    /// Translates a singular/plural pair (`one` / `other`). `{{count}}` is written as the reader's
    /// language writes numbers, unless `extra_values` names its own.
    pub fn translate_plural(
        &self,
        one: &str,
        other: &str,
        count: i64,
        extra_values: &[(&str, &str)],
    ) -> String {
        let one_only_for_one = other.contains("{{count}}") && !one.contains("{{count}}");
        let use_one = if one_only_for_one {
            count == 1
        } else {
            is_cldr_one(self.language, count)
        };
        let key_one = format!("{other}_one");
        let (template, translated) = if use_one {
            if let Some(found) = self.lookup(&key_one) {
                (found, self.language != DEFAULT_LANGUAGE)
            } else if self.language == DEFAULT_LANGUAGE {
                (one, false)
            } else if let Some(found_other) = self.lookup(other) {
                (found_other, true)
            } else {
                (if count == 1 { one } else { other }, false)
            }
        } else if let Some(found) = self.lookup(other) {
            (found, self.language != DEFAULT_LANGUAGE)
        } else {
            (other, false)
        };

        let count_str = figures::format_number(count as f64, self.language);
        let mut all_values: Vec<(&str, &str)> = Vec::with_capacity(extra_values.len() + 1);
        if !extra_values.iter().any(|(k, _)| *k == "count") {
            all_values.push(("count", &count_str));
        }
        all_values.extend_from_slice(extra_values);

        self.fill(template, translated, &all_values)
    }
}

fn is_cldr_one(lang: &str, count: i64) -> bool {
    let abs = count.unsigned_abs();
    match lang {
        "fr" | "fa" | "hi" | "pt" => abs <= 1,
        "ru" => abs % 10 == 1 && abs % 100 != 11,
        "ja" | "ko" | "zh-CN" | "zh-TW" => false,
        _ => abs == 1,
    }
}

/// A value placed after OneUptime's own words for a reader of `language`
/// (`isolateValueForReader`): in a language read from the right, its first line isolated
/// (FSI ... PDI) unless it is a link, so "API (EU)" keeps its closing bracket at its end; as it
/// is in every other language.
pub fn isolate_value_for_reader(language: &str, value: &str) -> String {
    let end = value.find(['\r', '\n']).unwrap_or(value.len());
    let (first_line, rest) = value.split_at(end);
    if !is_rtl_language(language) || first_line.trim().is_empty() || is_url_or_mailto(first_line) {
        return value.to_string();
    }
    format!("\u{2068}{first_line}\u{2069}{rest}")
}

/// What stands between the items of a list in `language` (`getListSeparator`).
pub fn list_separator(language: &str) -> &'static str {
    match language {
        "ar" | "fa" => "\u{060C} ",
        "ja" | "zh-CN" | "zh-TW" => "\u{3001}",
        _ => ", ",
    }
}

fn is_url_or_mailto(val: &str) -> bool {
    let lower = val.to_ascii_lowercase();
    lower.starts_with("http:") || lower.starts_with("https:") || lower.starts_with("mailto:")
}

fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Matches a single `{{ key }}` placeholder starting at byte offset `at`, returning `(key, end_byte)`.
pub fn placeholder_at(text: &str, at: usize) -> Option<(&str, usize)> {
    let rest = text.get(at..)?.strip_prefix("{{")?;
    let inner = rest.trim_start_matches(is_js_whitespace);
    let name_len = inner
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
        .unwrap_or(inner.len());
    let (name, after) = inner.split_at(name_len);
    let closing = after
        .trim_start_matches(is_js_whitespace)
        .strip_prefix("}}")?;
    (!name.is_empty()).then(|| (name, text.len() - closing.len()))
}

/// Finds every non-overlapping `{{ key }}` placeholder in `text`, leftmost first, where `key`
/// matches `[A-Za-z0-9_.]+` surrounded by optional JavaScript whitespace (`/\{\{\s*([\w.]+)\s*\}\}/g`).
///
/// Returns `(start_byte, key, end_byte)` for each match.
pub fn find_placeholders(text: &str) -> Vec<(usize, &str, usize)> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = text.get(from..).and_then(|rest| rest.find("{{")) {
        let at = from + offset;
        match placeholder_at(text, at) {
            Some((name, end)) => {
                found.push((at, name, end));
                from = end;
            }
            None => from = at + 1,
        }
    }
    found
}

/// Replaces each `{{ key }}` placeholder in `template` whose key `resolve` maps to `Some(value)`,
/// leaving unknown or malformed placeholders untouched in a single pass.
pub fn fill_placeholders<'a, F>(template: &str, mut resolve: F) -> String
where
    F: FnMut(&str) -> Option<Cow<'a, str>>,
{
    let mut out = String::with_capacity(template.len());
    let mut cursor = 0;
    for (start, key, end) in find_placeholders(template) {
        if let Some(value) = resolve(key) {
            out.push_str(template.get(cursor..start).unwrap_or_default());
            out.push_str(&value);
            cursor = end;
        }
    }
    out.push_str(template.get(cursor..).unwrap_or_default());
    out
}

fn fill_template(template: &str, values: &[(&str, &str)], isolate_rtl: bool) -> String {
    fill_placeholders(template, |key| {
        let (_, val) = values.iter().find(|(k, _)| *k == key)?;
        if isolate_rtl && !val.is_empty() && !is_url_or_mailto(val) {
            Some(Cow::Owned(format!("\u{2068}{val}\u{2069}")))
        } else {
            Some(Cow::Borrowed(*val))
        }
    })
}

fn apply_typography(language: &str, text: &str) -> String {
    match language {
        "fa" => text.replace(" \u{00B7} ", " \u{2022} "),
        "fr" => text
            .replace(" ;", "\u{202F};")
            .replace(" !", "\u{202F}!")
            .replace(" ?", "\u{202F}?")
            .replace(" :", "\u{00A0}:")
            .replace(" \u{00BB}", "\u{00A0}\u{00BB}")
            .replace("\u{00AB} ", "\u{00AB}\u{00A0}"),
        _ => text.to_string(),
    }
}

/// Root email template language variables matching `getEmailLanguageVariables` in `EmailLanguage.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailLanguageVariables {
    /// Set for all non-English locales.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email_language: Option<&'static str>,
    /// Set to `"rtl"` for Arabic and Persian.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email_direction: Option<&'static str>,
    /// Set to `"true"` for Arabic and Persian.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_email_right_to_left: Option<&'static str>,
}

/// Builds `EmailLanguageVariables` matching `getEmailLanguageVariables(language)`.
pub fn email_language_variables(language: Option<&str>) -> EmailLanguageVariables {
    let code = to_reader_language(language);
    if code == DEFAULT_LANGUAGE {
        return EmailLanguageVariables {
            email_language: None,
            email_direction: None,
            is_email_right_to_left: None,
        };
    }
    if is_rtl_language(code) {
        EmailLanguageVariables {
            email_language: Some(code),
            email_direction: Some("rtl"),
            is_email_right_to_left: Some("true"),
        }
    } else {
        EmailLanguageVariables {
            email_language: Some(code),
            email_direction: None,
            is_email_right_to_left: None,
        }
    }
}

/// Returns `"right"` for RTL emails, `"left"` for LTR emails (`{{emailStart}}`).
pub fn email_start(language: Option<&str>) -> &'static str {
    if is_rtl_language(to_reader_language(language)) {
        "right"
    } else {
        "left"
    }
}

/// Returns `"left"` for RTL emails, `"right"` for LTR emails (`{{emailEnd}}`).
pub fn email_end(language: Option<&str>) -> &'static str {
    if is_rtl_language(to_reader_language(language)) {
        "left"
    } else {
        "right"
    }
}

/// Returns the map representation of `EmailLanguageVariables` matching Node's exact JSON shape.
pub fn email_language_variables_map(
    language: Option<&str>,
) -> BTreeMap<&'static str, &'static str> {
    let vars = email_language_variables(language);
    let mut map = BTreeMap::new();
    if let Some(lang) = vars.email_language {
        map.insert("emailLanguage", lang);
    }
    if let Some(dir) = vars.email_direction {
        map.insert("emailDirection", dir);
    }
    if let Some(rtl) = vars.is_email_right_to_left {
        map.insert("isEmailRightToLeft", rtl);
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const GOLDEN_I18N_JSON: &str = include_str!("../fixtures/golden_i18n.json");

    #[test]
    fn golden_node_i18n_fixtures_match_all_18_locales() -> Result<(), Box<dyn std::error::Error>> {
        let golden: Value = serde_json::from_str(GOLDEN_I18N_JSON)?;
        assert_eq!(golden["localeCount"], 18);
        assert_eq!(SUPPORTED_LOCALES.len(), 18);

        let fixtures = golden["localeFixtures"]
            .as_array()
            .ok_or("missing localeFixtures")?;
        assert_eq!(fixtures.len(), 18);

        for entry in fixtures {
            let code = entry["locale"].as_str().ok_or("locale")?;
            let normalized = entry["normalized"].as_str().ok_or("normalized")?;
            assert_eq!(to_reader_language(Some(code)), normalized);

            let tr = ServerTranslator::for_reader(Some(code));
            let plain = ServerTranslator::plain(Some(code));
            assert_eq!(tr.language(), normalized);
            assert!(tr.key_count() > 900);

            assert_eq!(
                tr.translate_text("Status"),
                entry["sampleWord"].as_str().ok_or("sampleWord")?,
                "Status mismatch for {code}"
            );
            assert_eq!(
                tr.translate_template("View {{resourceName}}", &[("resourceName", "API Gateway")]),
                entry["fallbackTemplate"].as_str().ok_or("fallback")?,
                "fallback mismatch for {code}"
            );
            assert_eq!(
                tr.translate_template(
                    "A new announcement has been posted for {{statusPageName}}.",
                    &[("statusPageName", "API Gateway")],
                ),
                entry["templateWithValue"].as_str().ok_or("tplVal")?,
                "templateWithValue mismatch for {code}"
            );
            assert_eq!(
                tr.translate_template(
                    "A new announcement has been posted for {{statusPageName}}.",
                    &[("statusPageName", "https://oneuptime.com")],
                ),
                entry["templateWithUrl"].as_str().ok_or("tplUrl")?,
                "templateWithUrl mismatch for {code}"
            );
            assert_eq!(
                plain.translate_template(
                    "A new announcement has been posted for {{statusPageName}}.",
                    &[("statusPageName", "API Gateway")],
                ),
                entry["plainTemplate"].as_str().ok_or("plain")?,
                "plainTemplate mismatch for {code}"
            );

            let expected_vars = &entry["emailVars"];
            let actual_vars = serde_json::to_value(email_language_variables_map(Some(code)))?;
            assert_eq!(&actual_vars, expected_vars, "emailVars mismatch for {code}");
        }

        // Accept-Language golden parity
        let accept_cases = golden["acceptLanguageCases"]
            .as_array()
            .ok_or("missing acceptLanguageCases")?;
        for case in accept_cases {
            let header = case["header"].as_str().ok_or("header")?;
            let expected = case["resolved"].as_str();
            assert_eq!(
                from_accept_language(header),
                expected,
                "Accept-Language mismatch for {header}"
            );
        }

        Ok(())
    }

    #[test]
    fn plurals_typography_edge_cases_and_email_helpers() {
        assert_eq!(to_supported_language("   "), None);
        assert_eq!(to_supported_language("zh-HK"), Some("zh-TW"));
        assert_eq!(to_supported_language("zh_cn"), Some("zh-CN"));
        assert_eq!(to_supported_language("nb-NO"), Some("no"));
        assert_eq!(to_reader_language(None), "en");

        // Long Accept-Language truncation & invalid q
        let long_hdr = format!("{}fr;q=0.8", "xx;q=0.1,".repeat(200));
        assert_eq!(from_accept_language(&long_hdr), None);
        assert_eq!(
            from_accept_language("de;q=0, fr;Q=bad, es;q=0.5"),
            Some("es")
        );
        assert_eq!(from_accept_language("en;q=0.9"), Some("en"));
        // The most wanted of the languages a text is written in.
        let no_arabic = |language: &str| language != "ar";
        assert_eq!(
            from_accept_language_among("ar, zh-HK;q=0.8, fr;q=0.9", no_arabic),
            Some("fr")
        );
        assert_eq!(from_accept_language_among("ar", no_arabic), None);

        // Plurals across English, French, Russian, Japanese, and fallback
        let en = ServerTranslator::for_reader(Some("en"));
        assert!(!en.has_translation("Status"));
        assert_eq!(
            en.translate_plural("1 backup code", "{{count}} backup codes", 1, &[]),
            "1 backup code"
        );
        assert_eq!(
            en.translate_plural("1 backup code", "{{count}} backup codes", 5, &[]),
            "5 backup codes"
        );
        assert_eq!(
            en.translate_plural("Fired once", "Fired {{count}} times", 1, &[]),
            "Fired once"
        );
        assert_eq!(
            en.translate_plural("Fired once", "Fired {{count}} times", 2, &[]),
            "Fired 2 times"
        );

        let fr = ServerTranslator::for_reader(Some("fr"));
        assert!(fr.has_translation("Status") || !fr.translate_text("Status").is_empty());
        let fr_plural_1 =
            fr.translate_plural("{{count}} backup code", "{{count}} backup codes", 1, &[]);
        let fr_plural_3 =
            fr.translate_plural("{{count}} backup code", "{{count}} backup codes", 3, &[]);
        assert!(fr_plural_1.contains('1'));
        assert!(fr_plural_3.contains('3'));
        // Untranslated English strings must NOT have French typography applied.
        assert_eq!(fr.translate_text("Hello !"), "Hello !");
        assert_eq!(fr.translate_text("Status : OK ?"), "Status : OK ?");
        assert_eq!(apply_typography("fr", "Hello !"), "Hello\u{202F}!");

        let ru = ServerTranslator::for_reader(Some("ru"));
        assert!(ru
            .translate_plural("{{count}} backup code", "{{count}} backup codes", 21, &[])
            .contains("21"));
        assert_eq!(
            ru.translate_plural("Unk one", "Unk {{count}} other", 1, &[("count", "one")]),
            "Unk one"
        );
        assert_eq!(
            ru.translate_plural("Unk one", "Unk {{count}} other", 2, &[]),
            "Unk 2 other"
        );

        let ja = ServerTranslator::for_reader(Some("ja"));
        assert!(ja
            .translate_plural("{{count}} backup code", "{{count}} backup codes", 1, &[])
            .contains('1'));

        let fa = ServerTranslator::for_reader(Some("fa"));
        // Untranslated English fallback keeps its original separator, while Persian typography transforms translated strings.
        assert_eq!(fa.translate_text("API \u{00B7} EU"), "API \u{00B7} EU");
        assert_eq!(apply_typography("fa", "A \u{00B7} B"), "A \u{2022} B");
        assert_eq!(email_start(Some("fa")), "right");
        assert_eq!(email_end(Some("fa")), "left");
        assert_eq!(email_start(Some("en")), "left");
        assert_eq!(email_end(Some("en")), "right");

        // Traditional Chinese tags with underscores or subtags map to zh-TW, never zh-CN.
        for tag in [
            "zh_Hant",
            "zh_MO",
            "zh_Hant_TW",
            "zh_Hant_HK",
            "zh-TW-u-ca-roc",
            "zh-HK-x-private",
            "zh-MO-u-nu-hanidec",
        ] {
            assert_eq!(to_supported_language(tag), Some("zh-TW"), "{tag}");
        }
        for tag in ["zh", "zh-CN", "zh_CN", "zh-Hans", "zh_Hans_CN", "zh-SG"] {
            assert_eq!(to_supported_language(tag), Some("zh-CN"), "{tag}");
        }

        // Unclosed brace & missing placeholder stay literal
        assert_eq!(
            en.translate_template("Hello {{missing}} and {{unclosed", &[]),
            "Hello {{missing}} and {{unclosed"
        );
        // Multi-byte truncation in Accept-Language, non-fr/ru/ja CLDR plural, and plural fallback
        let long_al = format!("{}é", "a".repeat(MAX_ACCEPT_LANGUAGE_LENGTH - 1));
        assert_eq!(from_accept_language(&long_al), None);
        let de = ServerTranslator::for_reader(Some("de"));
        assert!(de
            .translate_plural("{{count}} alert", "{{count}} alerts", 1, &[])
            .contains('1'));
        let es = ServerTranslator::for_reader(Some("es"));
        assert!(!es.translate_plural("1 item", "Status", 1, &[]).is_empty());
        assert_eq!(from_accept_language("de-DE;extra=1;q=0.8"), Some("de"));
    }

    /// The server's sentences in English.
    fn sentences() -> Vec<&'static String> {
        let english = locales().dictionaries.get(DEFAULT_LANGUAGE);
        english.into_iter().flat_map(HashMap::keys).collect()
    }

    /// `english` with `value` in each of its places.
    fn said_with(language: &str, english: &str, value: &str) -> String {
        let values: Vec<(&str, &str)> = find_placeholders(english)
            .into_iter()
            .map(|(_, name, _)| (name, value))
            .collect();
        ServerTranslator::for_reader(Some(language)).translate_template(english, &values)
    }

    #[test]
    fn a_value_stays_as_it_was_written_in_every_sentence_of_every_language() {
        // Each mark that some language sets in a way of its own.
        let value = "a ; b ! c ? d : \u{AB} e \u{BB} \u{B7} f";
        assert!(sentences().len() > 1_000);
        for &language in SUPPORTED_LOCALES {
            for english in sentences() {
                let said = said_with(language, english, value);
                let places = find_placeholders(english).len();
                assert_eq!(said.matches(value).count(), places, "{language}: {said}");
            }
        }
    }

    #[test]
    fn the_server_s_own_words_are_set_as_french_sets_them() {
        let mut held = 0;
        for english in sentences() {
            let said = said_with("fr", english, "x");
            for mark in [" ;", " !", " ?", " :", " \u{BB}", "\u{AB} "] {
                assert!(!said.contains(mark), "{said}");
            }
            held += usize::from(said.contains(['\u{A0}', '\u{202F}']));
        }
        assert!(held > 100, "{held}");
    }

    #[test]
    fn a_count_is_written_as_the_reader_s_language_writes_numbers() {
        let codes = |language, count, values: &[(&str, &str)]| {
            ServerTranslator::plain(Some(language)).translate_plural(
                "{{count}} backup code",
                "{{count}} backup codes",
                count,
                values,
            )
        };
        for (language, said) in [
            ("en", "1,234 backup codes"),
            ("de", "1.234 Backup-Codes"),
            ("fr", "1\u{202F}234 codes de secours"),
            ("fa", "\u{6F1}\u{66C}\u{6F2}\u{6F3}\u{6F4} کد پشتیبان"),
        ] {
            assert_eq!(codes(language, 1234, &[]), said);
        }
        // A caller that writes the count itself is taken at its word.
        assert_eq!(codes("de", 1234, &[("count", "1234")]), "1234 Backup-Codes");
    }

    #[test]
    fn a_count_takes_the_form_its_language_has_for_it() {
        let ones = |language| -> Vec<i64> {
            (0..=22)
                .filter(|count| is_cldr_one(language, *count))
                .collect()
        };
        for &language in SUPPORTED_LOCALES {
            let expected: &[i64] = match language {
                "fa" | "fr" | "hi" | "pt" => &[0, 1],
                "ru" => &[1, 21],
                "ja" | "ko" | "zh-CN" | "zh-TW" => &[],
                _ => &[1],
            };
            assert_eq!(ones(language), expected, "{language}");
        }
    }

    #[test]
    fn a_list_has_the_separator_of_its_language() {
        for (language, separator) in [
            ("en", ", "),
            ("de", ", "),
            ("ko", ", "),
            ("ar", "\u{060C} "),
            ("fa", "\u{060C} "),
            ("ja", "\u{3001}"),
            ("zh-CN", "\u{3001}"),
            ("zh-TW", "\u{3001}"),
        ] {
            assert_eq!(list_separator(language), separator, "{language}");
        }
    }

    #[test]
    fn placeholder_scanning_and_single_pass_substitution() {
        assert_eq!(
            find_placeholders("a {{ first }} {{{second.id}}} {{ bad key }} {{unclosed"),
            vec![(2, "first", 13), (15, "second.id", 28)]
        );
        let filled = fill_placeholders(
            "Hello {{ name }} ({{ user.id }}), keep {{missing}} and {{{name}}}",
            |key| match key {
                // Replacement text containing another placeholder must not be re-expanded.
                "name" => Some(Cow::Borrowed("{{user.id}}")),
                "user.id" => Some(Cow::Borrowed("42")),
                _ => None,
            },
        );
        assert_eq!(
            filled,
            "Hello {{user.id}} (42), keep {{missing}} and {{{user.id}}}"
        );
    }
}
