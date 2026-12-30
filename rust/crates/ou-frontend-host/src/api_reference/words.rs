//! The reference's words in each language: `Locales/<language>.json`, which the image keeps
//! beside the reference's static files.

use crate::docs::{apply_french_nbsp_in_html, DEFAULT_DOCS_LANGUAGE, SUPPORTED_DOCS_LANGUAGES};
use ou_notifications::email_words::with_numbers_kept_with_units;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

/// Each language's words.
#[derive(Debug, Default)]
pub(super) struct ReferenceWords {
    locales: HashMap<&'static str, Value>,
}

impl ReferenceWords {
    /// The words in `directory`, a file a language. A language whose file cannot be read has
    /// its pages in English, and the log says so.
    pub(super) fn load(directory: &Path) -> Self {
        let mut locales = HashMap::new();
        for language in SUPPORTED_DOCS_LANGUAGES {
            let file = directory.join(format!("{}.json", language.code));
            let words = std::fs::read(&file)
                .map_err(|error| error.to_string())
                .and_then(|raw| serde_json::from_slice(&raw).map_err(|error| error.to_string()));
            match words {
                Ok(words) => {
                    locales.insert(language.code, words);
                }
                Err(error) => tracing::warn!(
                    file = %file.display(),
                    error,
                    "the API reference's words in {} could not be read",
                    language.english_name
                ),
            }
        }
        Self { locales }
    }

    fn find(&self, lang: &str, key: &str) -> Option<&str> {
        let locale = self.locales.get(lang)?;
        key.split('.')
            .try_fold(locale, |words, name| words.get(name))?
            .as_str()
    }

    /// `key` (`ui.guides`, `pages.errors.title`) in `lang`: the language's own words, else the
    /// English ones, else the key. No line breaks between a number and its unit, nor before the
    /// marks French sets apart with a space.
    pub(super) fn text(&self, lang: &str, key: &str) -> String {
        let english = self.find(DEFAULT_DOCS_LANGUAGE, key).unwrap_or(key);
        match self.find(lang, key).filter(|own| *own != english) {
            Some(own) => {
                let kept = with_numbers_kept_with_units(own, english, false);
                match lang {
                    "fr" => apply_french_nbsp_in_html(&kept),
                    _ => kept,
                }
            }
            None => english.to_string(),
        }
    }
}
