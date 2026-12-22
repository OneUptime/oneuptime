//! What a field's name says it holds (Node's `FieldNameHints.ts`).
//!
//! Column, key and attribute names are the cheapest evidence a scan has: `customer_email`,
//! `dateOfBirth` and `http.request.header.authorization` say what they hold before a single value
//! is read. A name is split into lower-case words - at every character that is not a letter or
//! digit, at every lower-to-upper case change (`dateOfBirth`), at every run of capitals followed by
//! a word (`SSNNumber` -> ssn, number) and between letters and digits - and a type's hint matches
//! when the hint's words appear in that order, next to each other.
//!
//! Only the last segment of a dotted path is read as the field's own name, so
//! `customer.address.city` is not a street address because of `address`; the segment before it is
//! read too where the last needs it, so `card.number` still hints a card number.

use crate::data_type_catalog::DATA_TYPE_CATALOG;
use crate::js::{JsStr, JsString};
use std::sync::LazyLock;

/// The most words of a name read: a field name is never a paragraph.
const MAX_NAME_WORDS: usize = 32;

/// The most of a name read.
const MAX_NAME_LENGTH: usize = 256;

/// The most of a field's path read: its name is read from these characters alone.
pub const MAX_FIELD_PATH_LENGTH: usize = 1_024;

/// Extra field names that hint at a data type: a project's own types'.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NameHints {
    /// The data type they hint at.
    pub data_type_id: String,
    /// The names, as a person writes them: `employee id`, `badgeNumber`.
    pub hints: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Lower,
    Upper,
    Digit,
    Other,
}

fn kind_of(unit: Option<u16>) -> Kind {
    match unit {
        Some(0x61..=0x7a) => Kind::Lower,
        Some(0x41..=0x5a) => Kind::Upper,
        Some(0x30..=0x39) => Kind::Digit,
        _ => Kind::Other,
    }
}

/// A name's words, in lower case.
pub fn split_field_name(name: JsStr<'_>) -> Vec<String> {
    let bounded = name.slice_to(MAX_NAME_LENGTH);
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut previous = Kind::Other;
    for (index, unit) in bounded.units().iter().enumerate() {
        let kind = kind_of(Some(*unit));
        let turns = match (previous, kind) {
            (_, Kind::Other) => true,
            (Kind::Lower, Kind::Upper) => true,
            (Kind::Digit, other) | (other, Kind::Digit) => other != Kind::Digit,
            // The last capital of a run that a lower-case letter follows starts the next word:
            // "SSNNumber" is "SSN" then "Number".
            (Kind::Upper, Kind::Upper) => kind_of(bounded.at(index + 1)) == Kind::Lower,
            _ => false,
        };
        if turns && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        if kind != Kind::Other {
            current.extend(char::from_u32(u32::from(*unit)).map(|c| c.to_ascii_lowercase()));
        }
        previous = kind;
    }
    if !current.is_empty() {
        words.push(current);
    }
    words.truncate(MAX_NAME_WORDS);
    words
}

/// Whether `hint_words` appear in `words` in order and next to each other.
pub fn contains_word_run(words: &[String], hint_words: &[impl AsRef<str>]) -> bool {
    !hint_words.is_empty()
        && words.windows(hint_words.len()).any(|run| {
            run.iter()
                .zip(hint_words)
                .all(|(word, hint)| word == hint.as_ref())
        })
}

/// The words of a generic last segment, which needs its parent to mean anything.
const GENERIC_LAST_SEGMENTS: [&str; 9] = [
    "number", "no", "num", "value", "id", "code", "key", "token", "data",
];

/// Whether a path's segment is an array index.
fn is_array_index(segment: JsStr<'_>) -> bool {
    segment.len() <= 9
        && segment
            .units()
            .iter()
            .all(|unit| (0x30..=0x39).contains(unit))
}

/// The words a field's name is read as: those of its last path segment, and of the one before it
/// when the last is a generic word ("number", "value", "id").
pub fn field_name_words(field_path: JsStr<'_>) -> Vec<String> {
    let bounded = field_path.slice_to(MAX_FIELD_PATH_LENGTH);
    let segments: Vec<JsStr<'_>> = bounded
        .units()
        // What separates a path's segments: . [ ] /
        .split(|unit| matches!(unit, 0x2e | 0x5b | 0x5d | 0x2f))
        .map(JsStr::from)
        .filter(|segment| !segment.is_empty() && !is_array_index(*segment))
        .collect();
    let Some((last, before)) = segments.split_last() else {
        return Vec::new();
    };
    let last = split_field_name(*last);
    let parent = before.last().filter(|_| {
        last.len() == 1
            && last
                .iter()
                .any(|word| GENERIC_LAST_SEGMENTS.contains(&word.as_str()))
    });
    match parent {
        Some(parent) => {
            let mut words = split_field_name(*parent);
            words.extend(last);
            words
        }
        None => last,
    }
}

static COMPILED_HINTS: LazyLock<Vec<(&'static str, Vec<&'static str>)>> = LazyLock::new(|| {
    DATA_TYPE_CATALOG
        .iter()
        .flat_map(|info| {
            info.name_hints
                .iter()
                .map(|hint| (info.id, hint.split(' ').collect()))
        })
        .collect()
});

/// The data types a field's name hints at, each once: the catalog's in its order, then those of the
/// extra hints a project's own types carry.
pub fn hinted_data_type_ids(field_path: JsStr<'_>, extra_hints: &[NameHints]) -> Vec<String> {
    let words = field_name_words(field_path);
    let mut hinted: Vec<String> = Vec::new();
    if words.is_empty() {
        return hinted;
    }
    for (data_type_id, hint) in COMPILED_HINTS.iter() {
        let is_known = hinted.iter().any(|known| known == data_type_id);
        if !is_known && contains_word_run(&words, hint) {
            hinted.push((*data_type_id).to_string());
        }
    }
    for extra in extra_hints {
        let is_hinted = extra.hints.iter().any(|hint| {
            contains_word_run(
                &words,
                &split_field_name(JsString::from(hint.as_str()).as_js()),
            )
        });
        if is_hinted && !hinted.contains(&extra.data_type_id) {
            hinted.push(extra.data_type_id.clone());
        }
    }
    hinted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(name: &str) -> Vec<String> {
        split_field_name(JsString::from(name).as_js())
    }

    fn hinted(path: &str) -> Vec<String> {
        hinted_data_type_ids(JsString::from(path).as_js(), &[])
    }

    #[test]
    fn a_name_is_split_where_its_case_and_its_kind_turn() {
        assert_eq!(words("dateOfBirth"), ["date", "of", "birth"]);
        assert_eq!(words("SSNNumber"), ["ssn", "number"]);
        assert_eq!(words("customer_email-2"), ["customer", "email", "2"]);
        assert_eq!(words("address1Line"), ["address", "1", "line"]);
        assert_eq!(words("1A2b"), ["1", "a", "2", "b"]);
        assert_eq!(words("émail é"), ["mail"]);
        assert_eq!(words(&"a_".repeat(60)).len(), 32);
        assert!(words("").is_empty() && words("__").is_empty());
    }

    #[test]
    fn a_generic_last_segment_is_read_with_its_parent() {
        let read = |path: &str| field_name_words(JsString::from(path).as_js());
        assert_eq!(read("customer.address.city"), ["city"]);
        assert_eq!(read("payment.card.number"), ["card", "number"]);
        assert_eq!(read("cards[0].number"), ["cards", "number"]);
        assert_eq!(read("items[12]"), ["items"]);
        assert_eq!(read("number"), ["number"]);
        assert!(read("[0].1").is_empty());
    }

    #[test]
    fn a_fields_name_hints_at_its_types() {
        assert_eq!(hinted("customer_email"), ["email-address"]);
        assert_eq!(hinted("card.number"), ["credit-card-number"]);
        assert!(hinted("status").is_empty());
        let extra = [NameHints {
            data_type_id: "custom:1".to_string(),
            hints: vec!["badge number".to_string(), "badgeNumber".to_string()],
        }];
        let path = JsString::from("employee.badgeNumber");
        assert_eq!(hinted_data_type_ids(path.as_js(), &extra), ["custom:1"]);
    }
}
