//! The tags that name languages ("de-AT-u-hc-h12"): reading them, their usual form, and the
//! language `Intl` answers a request in.

use std::collections::HashSet;

use crate::data::{Bundles, Topic};
use crate::shared::{is_supported, shared};
use crate::value::{Error, Value};

/// The language Node.js writes in where a script names none.
pub(crate) const DEFAULT: &str = "en-US";

/// The longest tag that is read. Node.js refuses some that are shorter, and none in use has half
/// of it.
const LONGEST_TAG: usize = 255;

/// A tag, read into its parts, in its usual form.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Locale {
    /// "de"
    pub(crate) language: String,
    /// "Latn"
    pub(crate) script: Option<String>,
    /// "AT"
    pub(crate) region: Option<String>,
    pub(crate) variants: Vec<String>,
    /// The attributes of its `u` part.
    attributes: Vec<String>,
    /// The settings in its `u` part, by key: ("hc", "h12").
    pub(crate) keywords: Vec<(String, String)>,
    /// Its other parts of one letter, as they stand, sorted.
    others: Vec<String>,
    /// What follows "x-".
    private: Option<String>,
}

impl Locale {
    /// The tag's parts, each in its usual form; `None` for what is no tag.
    pub(crate) fn parse(tag: &str) -> Option<Locale> {
        if tag.len() > LONGEST_TAG {
            return None;
        }
        let lower = tag.to_ascii_lowercase();
        let mut subtags = lower.split('-').peekable();
        let mut locale = Locale {
            language: subtags.next()?.to_string(),
            ..Locale::default()
        };
        if !is_language(&locale.language) {
            return None;
        }
        if let Some(script) = subtags.next_if(|part| is_script(part)) {
            locale.script = Some(titled(script));
        }
        if let Some(region) = subtags.next_if(|part| is_region(part)) {
            locale.region = Some(region.to_ascii_uppercase());
        }
        while let Some(variant) = subtags.next_if(|part| is_variant(part)) {
            if locale.variants.iter().any(|known| known == variant) {
                return None;
            }
            locale.variants.push(variant.to_string());
        }
        let mut singletons = Vec::new();
        while let Some(singleton) = subtags.next() {
            if singleton.len() != 1 || !singleton.chars().all(|c| c.is_ascii_alphanumeric()) {
                return None;
            }
            if singletons.contains(&singleton) {
                return None;
            }
            singletons.push(singleton);
            let shortest = if singleton == "x" { 1 } else { 2 };
            let mut parts = Vec::new();
            while let Some(part) = subtags.next_if(|part| singleton == "x" || part.len() != 1) {
                if !is_subtag(part, shortest) {
                    return None;
                }
                parts.push(part);
            }
            if parts.is_empty() {
                return None;
            }
            match singleton {
                "x" => locale.private = Some(parts.join("-")),
                "u" => locale.read_settings(&parts)?,
                _ => locale
                    .others
                    .push(format!("{singleton}-{}", parts.join("-"))),
            }
        }
        locale.make_canonical();
        Some(locale)
    }

    /// The attributes and the settings of a `u` part. Of a key given twice, the first counts.
    fn read_settings(&mut self, parts: &[&str]) -> Option<()> {
        let mut parts = parts.iter().peekable();
        while let Some(attribute) = parts.next_if(|part| part.len() > 2) {
            self.attributes.push((*attribute).to_string());
        }
        while let Some(key) = parts.next() {
            if !key.ends_with(|c: char| c.is_ascii_alphabetic()) {
                return None;
            }
            let mut value = Vec::new();
            while let Some(part) = parts.next_if(|part| part.len() > 2) {
                value.push(*part);
            }
            if self.keyword(key).is_none() {
                self.keywords.push(((*key).to_string(), value.join("-")));
            }
        }
        Some(())
    }

    fn make_canonical(&mut self) {
        self.replace_language();
        // The two kinds of Armenian are languages today.
        self.variants
            .retain(|variant| !matches!(variant.as_str(), "arevela" | "arevmda"));
        if self.variants == ["posix"] {
            self.variants.clear();
            if self.keyword("va").is_none() {
                self.keywords.push(("va".to_string(), "posix".to_string()));
            }
        }
        if let Some(script) = self.script.as_mut() {
            if let Some(name) = shared().canonical.scripts.get(script) {
                script.clone_from(name);
            }
        }
        self.replace_region();
        for variant in &mut self.variants {
            if let Some(name) = shared().canonical.variants.get(variant) {
                variant.clone_from(name);
            }
        }
        self.variants.sort();
        self.attributes.sort();
        self.attributes.dedup();
        self.others.sort();
        for (key, value) in &mut self.keywords {
            if matches!(key.as_str(), "kb" | "kc" | "kh" | "kk" | "kn") && value == "yes" {
                value.clear();
            }
            if value == "true" {
                value.clear();
            }
            if key == "ms" && value == "imperial" {
                *value = "uksystem".to_string();
            }
            let names = shared().canonical.types.get(key.as_str());
            if let Some(name) = names.and_then(|names| names.get(value.as_str())) {
                value.clone_from(name);
            }
            if matches!(key.as_str(), "rg" | "sd") {
                if let Some(name) = shared().canonical.subdivisions.get(value.as_str()) {
                    *value = name.split(' ').next().unwrap_or_default().to_lowercase();
                }
            }
            if key == "tz" {
                *value = usual_zone_code(value);
            }
        }
        self.keywords.sort();
    }

    fn replace_language(&mut self) {
        let languages = &shared().canonical.languages;
        // A name may stand for a language with one of its variants ("hy-arevela").
        let of_variant = self.variants.iter().position(|variant| {
            languages.contains_key(&format!("{}_{variant}", self.language))
                || languages.contains_key(&format!("{}_{}", self.language, variant.to_uppercase()))
        });
        let name = match of_variant {
            Some(at) => {
                let variant = self.variants.remove(at);
                languages
                    .get(&format!("{}_{variant}", self.language))
                    .or_else(|| {
                        languages.get(&format!("{}_{}", self.language, variant.to_uppercase()))
                    })
            }
            None => languages.get(&self.language),
        };
        let Some(name) = name else { return };
        let mut parts = name.split('_');
        self.language = parts.next().unwrap_or_default().to_string();
        for part in parts {
            if part.len() == 4 {
                self.script.get_or_insert_with(|| part.to_string());
            } else {
                self.region.get_or_insert_with(|| part.to_string());
            }
        }
    }

    fn replace_region(&mut self) {
        let Some(region) = &self.region else { return };
        let Some(names) = shared().canonical.territories.get(region) else {
            return;
        };
        // Where a region became several, it is the one its language is most spoken in.
        let likely = names.contains(' ').then(|| {
            Locale {
                region: None,
                ..self.clone()
            }
            .maximized()
            .region
        });
        let name = match likely.flatten() {
            Some(likely) if names.split(' ').any(|name| name == likely) => likely,
            _ => names.split(' ').next().unwrap_or_default().to_string(),
        };
        self.region = Some(name);
    }

    /// The language without what its tag sets ("-u-nu-arab").
    pub(crate) fn without_settings(mut self) -> Locale {
        self.keywords.clear();
        self
    }

    /// The setting `key` of its `u` part; "" is `true`.
    pub(crate) fn keyword(&self, key: &str) -> Option<&str> {
        self.keywords
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    pub(crate) fn set_keyword(&mut self, key: &str, value: &str) {
        self.keywords.retain(|(name, _)| name != key);
        self.keywords.push((key.to_string(), value.to_string()));
        self.keywords.sort();
    }

    /// The tag without what follows a single letter: "de-AT".
    pub(crate) fn base(&self) -> String {
        self.parts("-")
    }

    /// The name of its data: "de_AT".
    pub(crate) fn data_name(&self) -> String {
        self.parts("_")
    }

    fn parts(&self, separator: &str) -> String {
        std::iter::once(&self.language)
            .chain(&self.script)
            .chain(&self.region)
            .chain(&self.variants)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(separator)
    }

    pub(crate) fn tag(&self) -> String {
        let mut extensions = self.others.clone();
        if !self.attributes.is_empty() || !self.keywords.is_empty() {
            let mut settings = vec!["u".to_string()];
            settings.extend(self.attributes.iter().cloned());
            for (key, value) in &self.keywords {
                settings.push(key.clone());
                if !value.is_empty() {
                    settings.push(value.clone());
                }
            }
            extensions.push(settings.join("-"));
        }
        extensions.sort();
        let private = self.private.as_ref().map(|private| format!("x-{private}"));
        std::iter::once(self.base())
            .chain(extensions)
            .chain(private)
            .collect::<Vec<_>>()
            .join("-")
    }

    /// With the script and the region most people mean who leave them out.
    pub(crate) fn maximized(&self) -> Locale {
        let language = match self.language.as_str() {
            "" => "und",
            language => language,
        };
        let (script, region) = (self.script.as_deref(), self.region.as_deref());
        let named = |parts: &[Option<&str>]| -> Option<&'static str> {
            let parts: Option<Vec<&str>> = parts.iter().copied().collect();
            Topic::Likely.line(&parts?.join("_"))
        };
        let of = |language: &str| {
            let language = Some(language);
            named(&[language, script, region])
                .or_else(|| named(&[language, script]))
                .or_else(|| named(&[language, region]))
                .or_else(|| named(&[language]))
        };
        let mut full = self.clone();
        let Some(likely) = of(language) else {
            return full;
        };
        let mut parts = likely.split('_');
        if let Some(part) = parts.next() {
            if language == "und" {
                full.language = part.to_string();
            }
        }
        if let Some(part) = parts.next() {
            full.script.get_or_insert_with(|| part.to_string());
        }
        if let Some(part) = parts.next() {
            full.region.get_or_insert_with(|| part.to_string());
        }
        full
    }

    /// Without the script and the region most people mean anyway.
    pub(crate) fn minimized(&self) -> Locale {
        let full = self.maximized();
        let bare = Locale {
            script: None,
            region: None,
            ..full.clone()
        };
        let with_region = Locale {
            region: full.region.clone(),
            ..bare.clone()
        };
        let with_script = Locale {
            script: full.script.clone(),
            ..bare.clone()
        };
        [bare, with_region, with_script]
            .into_iter()
            .find(|shorter| shorter.maximized() == full)
            .unwrap_or(full)
    }

    /// The region whose habits count: the one of `rg`, its own, or the likely one.
    pub(crate) fn region_of_habits(&self) -> String {
        if let Some(region) = self.keyword("rg") {
            if let Some(region) = region.strip_suffix("zzzz") {
                return region.to_uppercase();
            }
        }
        self.region
            .clone()
            .or_else(|| self.maximized().region)
            .unwrap_or_else(|| "001".to_string())
    }
}

/// The value of `tz` that is usual: a zone's code of an older name is replaced.
fn usual_zone_code(code: &str) -> String {
    shared()
        .canonical
        .types
        .get("tz")
        .and_then(|names| names.get(code))
        .map_or_else(|| code.to_string(), Clone::clone)
}

fn titled(script: &str) -> String {
    let mut letters = script.chars();
    letters.next().map_or(String::new(), |first| {
        first.to_ascii_uppercase().to_string() + letters.as_str()
    })
}

fn is_letters(part: &str) -> bool {
    part.bytes().all(|byte| byte.is_ascii_alphabetic())
}

fn is_language(part: &str) -> bool {
    matches!(part.len(), 2 | 3 | 5..=8) && is_letters(part)
}

fn is_script(part: &str) -> bool {
    part.len() == 4 && is_letters(part)
}

fn is_region(part: &str) -> bool {
    (part.len() == 2 && is_letters(part))
        || (part.len() == 3 && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn is_variant(part: &str) -> bool {
    is_subtag(part, 5)
        || (part.len() == 4 && part.starts_with(|c: char| c.is_ascii_digit()) && is_subtag(part, 4))
}

fn is_subtag(part: &str, shortest: usize) -> bool {
    (shortest..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// Whether what is wrong with a tag stands behind its language, region and variants. V8 names such
/// tags in small letters, and all others as they were given.
fn begins_like_a_tag(tag: &str) -> bool {
    let tag = tag.strip_suffix('-').unwrap_or(tag);
    let mut parts = tag.split('-').peekable();
    if !parts.next().is_some_and(is_language) {
        return false;
    }
    parts.next_if(|part| is_script(part));
    parts.next_if(|part| is_region(part));
    while parts.next_if(|part| is_variant(part)).is_some() {}
    parts.next().is_none_or(|part| part.len() == 1)
}

/// The tags a script asks for (`CanonicalizeLocaleList`).
pub(crate) fn requested(locales: &Value) -> Result<Vec<Locale>, Error> {
    let read = |value: &Value| {
        let tag = match value {
            Value::Text(tag) => tag.clone(),
            // An Intl.Locale goes by its tag.
            Value::Object(_) => value.get("locale").to_text(),
            _ => return Err(Error::type_error("Language ID should be string or object.")),
        };
        Locale::parse(&tag).ok_or_else(|| {
            let tag = if begins_like_a_tag(&tag) {
                tag.to_ascii_lowercase()
            } else {
                tag
            };
            Error::range(format!("Invalid language tag: {tag}"))
        })
    };
    let mut found: Vec<Locale> = Vec::new();
    let mut tags_found = HashSet::new();
    match locales {
        Value::Undefined | Value::Bool(_) | Value::Number(_) | Value::BigInt(_) => {}
        Value::Null => {
            return Err(Error::type_error(
                "Cannot convert undefined or null to object",
            ));
        }
        Value::Object(_) if *locales.get("locale") == Value::Undefined => {}
        Value::Text(_) | Value::Object(_) => found.push(read(locales)?),
        Value::List(tags) => {
            for tag in tags {
                let locale = read(tag)?;
                if tags_found.insert(locale.tag()) {
                    found.push(locale);
                }
            }
        }
    }
    Ok(found)
}

/// The language `Intl.<service>` answers `requested` in: the first it knows, itself or with parts
/// left out from its end, else the default one. It has the settings that were asked for.
pub(crate) fn resolve(service: &str, requested: &[Locale]) -> Locale {
    for locale in requested {
        if let Some(known) = lookup(service, locale) {
            return Locale {
                keywords: locale.keywords.clone(),
                ..known
            };
        }
    }
    Locale::parse(DEFAULT).unwrap_or_default()
}

pub(crate) fn lookup(service: &str, locale: &Locale) -> Option<Locale> {
    let base = locale.base();
    let mut tag = base.as_str();
    loop {
        if is_supported(service, tag) {
            return Locale::parse(tag);
        }
        tag = tag.rsplit_once('-')?.0;
    }
}

/// The numbering system of a formatter: the one an option names, else the tag's, else the one of
/// the language. `settings` are the tag's; the one that counts stays in `locale`.
pub(crate) fn numbering(
    option: Option<String>,
    settings: &[(String, String)],
    locale: &mut Locale,
    numbers: &Bundles,
) -> String {
    let is_known = |name: &str| shared().digits.contains_key(name);
    let option = option.filter(|name| is_known(name));
    let setting = settings
        .iter()
        .find(|(key, value)| key == "nu" && is_known(value))
        .map(|(_, value)| value.as_str());
    if let Some(setting) = setting.filter(|setting| option.as_deref().is_none_or(|o| o == *setting))
    {
        locale.set_keyword("nu", setting);
    }
    option
        .or_else(|| setting.map(str::to_string))
        .unwrap_or_else(|| numbers.text("default").unwrap_or("latn").to_string())
}
