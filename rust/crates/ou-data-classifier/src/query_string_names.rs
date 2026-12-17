//! A person's name in a URL's query string, by the parameter's name (Node's `QueryStringNames.ts`,
//! #11034).
//!
//! No pattern tells a person's name from any other word, so Data Security finds a name by the field
//! that holds it - or by the names-and-addresses model in free text. A URL holds fields of its own:
//! `/profile?full_name=Jos%C3%A9%20Garc%C3%ADa`. A query parameter is read as the field it is: one
//! whose name a person's name's field would have (full_name, firstName, surname), its value read as
//! a query string writes it and with a name's shape, is that person's name. Placed on the characters
//! the value is written with, escapes and all, so it is hidden there.
//!
//! Not a parameter named "name" alone, a product's or a city's name as often as a person's; nor a
//! value no one is called: a placeholder ("null", "guest"), a sort's direction
//! (`sort[last_name]=desc`), a file's name (`fname=report.pdf`).

use crate::field_name_hints::hinted_data_type_ids;
use crate::js::{JsStr, JsString};
use crate::percent_decoded_text::PercentDecodedText;
use crate::recognized_entity::{is_test_person_name, normalize_recognized_value};
use crate::regexp::Regex;
use std::sync::LazyLock;

/// The data type a query parameter's name finds.
pub const QUERY_NAME_DATA_TYPE_ID: &str = "person-name";

/// A parameter of a query string - after "?", "&" or ";", or a text's start (a bare query string)
/// - its name and its value. Bounded: a name of 64 characters, a value of 256.
static QUERY_PARAMETER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::built_in(
        r#"(?<=^|[?&;])([A-Za-z0-9_.%[\]-]{1,64})=([^&#\s"'<>;]{1,256})"#,
        "g",
    )
});

/// Every person's name hint holds these letters: what rules a text, or a key, out at once.
static NAME_LETTERS: LazyLock<Regex> = LazyLock::new(|| Regex::built_in("name", "i"));

/// A name's shape: a letter first, then letters, marks and what joins a name's parts.
static NAME_SHAPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::built_in(r"^\p{L}[\p{L}\p{M}' .-]{0,63}$", "u"));

/// A file's name: no space, and an extension after its last dot.
static FILE_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::built_in(r"^[^ ]+\.[a-z0-9]{1,5}$", ""));

/// What a form or an API puts where no one's name was given: a placeholder, a sort's direction.
const PLACEHOLDERS: &[&str] = &[
    "admin",
    "all",
    "anonymous",
    "any",
    "asc",
    "ascending",
    "default",
    "desc",
    "descending",
    "empty",
    "false",
    "guest",
    "me",
    "n/a",
    "na",
    "name",
    "nil",
    "none",
    "null",
    "root",
    "self",
    "string",
    "test",
    "true",
    "undefined",
    "unknown",
    "user",
    "value",
];

/// A person's name a query string holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QueryStringName {
    /// Where the value is written in the text.
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// The name as it reads, its spaces collapsed.
    pub(crate) normalized: JsString,
    pub(crate) is_test_value: bool,
}

/// The person's names a text's query strings hold, by their parameters' names.
pub(crate) fn find_query_string_names(text: JsStr<'_>) -> Vec<QueryStringName> {
    if text.index_of_unit(0x3d, 0).is_none() || !NAME_LETTERS.is_match(text) {
        return Vec::new();
    }
    QUERY_PARAMETER
        .find_iter(text)
        .filter_map(|found| {
            let (key_start, key_end) = found.group(1)?;
            let key = PercentDecodedText::readable_of(text.slice(key_start, key_end));
            // Cheap first: a key without "name" is named for no one's name.
            let is_named = NAME_LETTERS.is_match(key.as_js())
                && hinted_data_type_ids(key.as_js(), &[])
                    .iter()
                    .any(|id| id == QUERY_NAME_DATA_TYPE_ID);
            if !is_named {
                return None;
            }
            let (start, end) = found.group(2)?;
            let readable = PercentDecodedText::readable_of(text.slice(start, end));
            // A query string's space, as written or escaped once more (%2B).
            let spaced: Vec<u16> = readable
                .units()
                .iter()
                .map(|unit| if *unit == 0x2b { 0x20 } else { *unit })
                .collect();
            let value = JsStr::from(spaced.as_slice()).trim();
            let lower = value.to_lower_case();
            if !NAME_SHAPE.is_match(value)
                || FILE_NAME.is_match(value)
                || PLACEHOLDERS.iter().any(|placeholder| lower == *placeholder)
            {
                return None;
            }
            let normalized = normalize_recognized_value(value);
            Some(QueryStringName {
                start,
                end,
                is_test_value: is_test_person_name(normalized.as_js()),
                normalized,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<(String, String, bool)> {
        let text = JsString::from(text);
        find_query_string_names(text.as_js())
            .into_iter()
            .map(|name| {
                (
                    text.as_js().slice(name.start, name.end).to_string(),
                    name.normalized.to_string(),
                    name.is_test_value,
                )
            })
            .collect()
    }

    #[test]
    fn a_parameter_named_for_a_persons_name_holds_one() {
        assert_eq!(
            names("/p?id=1&full_name=Jos%C3%A9%20Garc%C3%ADa&x=2"),
            [(
                "Jos%C3%A9%20Garc%C3%ADa".to_string(),
                "José García".to_string(),
                false
            )]
        );
        assert_eq!(
            names("firstName=Jane+Doe"),
            [("Jane+Doe".to_string(), "Jane Doe".to_string(), true)]
        );
        for text in [
            "?name=Ada",
            "?file_name=Ada",
            "?sort[last_name]=desc",
            "?fname=report.pdf",
            "?last_name=1234",
            "full name is Ada",
        ] {
            assert!(names(text).is_empty(), "{text}");
        }
    }
}
