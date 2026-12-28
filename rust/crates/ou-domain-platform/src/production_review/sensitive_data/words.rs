//! A kind of data in a sentence of OneUptime's own (Node's
//! `ProductionReview/SensitiveData/SensitiveDataWords.ts` at `9d77202ce4e`).
//!
//! The points OneUptime writes itself, before or without OneUptime AI, say what a line writes
//! in a sentence: "Writes an email address to a log". A catalog name is a label ("Email
//! address", "US Social Security number", "IBAN"), so here it is put in a sentence: its first
//! word lower case unless it is an abbreviation, after the article its sound takes.

use ou_data_classifier::js::JsString;

use super::names::NamedDataType;

/// The letters an abbreviation is read with a vowel's sound: an NHS number, an IBAN.
const VOWEL_SOUNDING_LETTERS: &str = "AEFHILMNORSX";

/// Nouns that are not counted: "writes biometric data", with no article.
const UNCOUNTED_NOUNS: &[&str] = &["data", "information"];

fn is_abbreviation(word: &str) -> bool {
    let units = JsString::from(word);
    units.as_js().len() >= 2
        && units
            .as_js()
            .units()
            .iter()
            .all(|code| matches!(code, 0x41..=0x5a | 0x30..=0x39))
}

/// `withArticle`: "an email address", "a US Social Security number", "an IBAN".
pub fn with_article(name: &str) -> String {
    let trimmed = ou_data_classifier::js::JsString::from(name);
    let trimmed = trimmed.as_js().trim().to_string();
    if trimmed.is_empty() {
        return "data".to_string();
    }
    let first_word = trimmed.split(' ').next().unwrap_or(&trimmed);
    let is_first_abbreviation = is_abbreviation(first_word);
    let phrase = if is_first_abbreviation {
        trimmed.clone()
    } else {
        let units = JsString::from(trimmed.as_str());
        let first = units.as_js().slice(0, 1).to_lower_case().to_string();
        format!("{first}{}", units.as_js().slice_from(1))
    };
    // Data and information are not counted: "writes biometric data".
    let last_word = phrase.rsplit(' ').next().unwrap_or(&phrase).to_lowercase();
    if UNCOUNTED_NOUNS.contains(&last_word.as_str()) {
        return phrase;
    }
    let first = phrase.chars().next().unwrap_or(' ');
    let uses_an = if is_first_abbreviation {
        VOWEL_SOUNDING_LETTERS.contains(first.to_ascii_uppercase())
    } else {
        "aeio".contains(first.to_ascii_lowercase())
    };
    format!("{} {phrase}", if uses_an { "an" } else { "a" })
}

/// `describeDataType`: a kind of data as a sentence of the rules names it - "an email address".
pub fn describe_data_type(named: &NamedDataType) -> String {
    with_article(&named.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_takes_the_article_its_sound_takes() {
        assert_eq!(with_article("Email address"), "an email address");
        assert_eq!(
            with_article("US Social Security number"),
            "a US Social Security number"
        );
        assert_eq!(with_article("IBAN"), "an IBAN");
        assert_eq!(with_article("NHS number"), "an NHS number");
        assert_eq!(with_article("Phone number"), "a phone number");
        assert_eq!(with_article("Biometric data"), "biometric data");
        assert_eq!(with_article("Health information"), "health information");
        assert_eq!(with_article("  "), "data");
        // "u" takes "a": a user name.
        assert_eq!(with_article("User name"), "a user name");
    }
}
