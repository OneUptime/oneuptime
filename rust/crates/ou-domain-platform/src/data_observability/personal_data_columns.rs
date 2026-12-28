//! What a field's name says it holds, and the new columns whose names say they hold personal
//! data (Node's `Common/Utils/DataSecurity/FieldNameHints.ts` and
//! `Common/Types/DataObservability/DataColumnSensitivity.ts` at `9d77202ce4e`).
//!
//! A name is split into lower-case words - at every character that is not an ASCII letter or
//! digit, at every lower-to-upper case change (`dateOfBirth`), at every run of capitals followed
//! by a word (`SSNNumber` -> ssn, number) and between letters and digits - and a type's hint
//! matches when the hint's words appear in that order, next to each other. A migration can start
//! collecting personal data with nobody having decided it should: Data Observability tells Data
//! Security about each new column whose name says so.

use super::data_type_catalog::{DataTypeInfo, DATA_TYPE_CATALOG};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_database_agent::rows::js_date_parse;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most words of a name read: a field name is never a paragraph.
const MAX_NAME_WORDS: usize = 32;

/// The most of a field's path read.
pub const MAX_FIELD_PATH_LENGTH: usize = 1_024;

/// How long a new column that holds personal data stays an issue.
pub const NEW_PERSONAL_DATA_COLUMN_WINDOW_IN_DAYS: i64 = 14;

/// The most new columns a store remembers: the newest are kept.
pub const MAX_NEW_PERSONAL_DATA_COLUMNS: usize = 50;

/// What is about a person (`PERSONAL_DATA_CATEGORIES`).
const PERSONAL_DATA_CATEGORIES: [&str; 5] = [
    "Contact and identity",
    "Government ID",
    "Financial",
    "Health",
    "Special category",
];

/// The last segments that need their parent to mean anything.
const GENERIC_LAST_SEGMENTS: [&str; 9] = [
    "number", "no", "num", "value", "id", "code", "key", "token", "data",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Lower,
    Upper,
    Digit,
    Other,
}

fn kind_of(unit: u16) -> Kind {
    match unit {
        97..=122 => Kind::Lower,
        65..=90 => Kind::Upper,
        48..=57 => Kind::Digit,
        _ => Kind::Other,
    }
}

fn flush(current: &mut String, words: &mut Vec<String>) {
    if !current.is_empty() && words.len() < MAX_NAME_WORDS {
        words.push(current.to_lowercase());
    }
    current.clear();
}

/// `splitFieldName`: the lower-case words of a name, of its first 256 UTF-16 code units.
pub fn split_field_name(name: &str) -> Vec<String> {
    let units: Vec<u16> = name.encode_utf16().take(256).collect();
    let mut words = Vec::new();
    let mut current = String::new();
    let mut previous = Kind::Other;
    for (index, unit) in units.iter().enumerate() {
        let kind = kind_of(*unit);
        if kind == Kind::Other {
            flush(&mut current, &mut words);
            previous = kind;
            continue;
        }
        if !current.is_empty() {
            let lower_to_upper = previous == Kind::Lower && kind == Kind::Upper;
            let letter_to_digit = (previous == Kind::Digit) != (kind == Kind::Digit);
            let next_is_lower = units
                .get(index + 1)
                .is_some_and(|next| kind_of(*next) == Kind::Lower);
            let capital_run_ends = previous == Kind::Upper && kind == Kind::Upper && next_is_lower;
            if lower_to_upper || letter_to_digit || capital_run_ends {
                flush(&mut current, &mut words);
            }
        }
        // Only ASCII letters and digits are ever kept.
        current.push(char::from(u8::try_from(*unit).unwrap_or(b'_')));
        previous = kind;
    }
    flush(&mut current, &mut words);
    words
}

/// `containsWordRun`: whether `hint` appears in `words` in order and next to each other.
pub fn contains_word_run(words: &[String], hint: &[&str]) -> bool {
    if hint.is_empty() || hint.len() > words.len() {
        return false;
    }
    words
        .windows(hint.len())
        .any(|window| window.iter().zip(hint).all(|(word, hint)| word == hint))
}

fn is_array_index(segment: &str) -> bool {
    (1..=9).contains(&segment.len()) && segment.bytes().all(|b| b.is_ascii_digit())
}

/// `getFieldNameWords`: the words of a field's last path segment, and of the one before it
/// when the last is a generic word.
pub fn field_name_words(field_path: &str) -> Vec<String> {
    let bounded: String = {
        let units: Vec<u16> = field_path
            .encode_utf16()
            .take(MAX_FIELD_PATH_LENGTH)
            .collect();
        String::from_utf16_lossy(&units)
    };
    let segments: Vec<&str> = bounded
        .split(['.', '[', ']', '/'])
        .filter(|segment| !segment.is_empty() && !is_array_index(segment))
        .collect();
    let Some(last) = segments.last() else {
        return Vec::new();
    };
    let last_words = split_field_name(last);
    if segments.len() > 1
        && last_words.len() == 1
        && GENERIC_LAST_SEGMENTS.contains(&last_words[0].as_str())
    {
        let mut words = split_field_name(segments[segments.len() - 2]);
        words.extend(last_words);
        return words;
    }
    last_words
}

/// `getHintedDataTypeIds` of the built-in catalog: the types a field's name hints at, in the
/// catalog's order.
pub fn hinted_data_types(field_path: &str) -> Vec<&'static DataTypeInfo> {
    if field_path.is_empty() {
        return Vec::new();
    }
    let words = field_name_words(field_path);
    if words.is_empty() {
        return Vec::new();
    }
    DATA_TYPE_CATALOG
        .iter()
        .filter(|info| {
            info.name_hints.iter().any(|hint| {
                let hint_words: Vec<&str> = hint.split(' ').collect();
                contains_word_run(&words, &hint_words)
            })
        })
        .collect()
}

/// `DATA_SENSITIVITY_RANK`: higher is more sensitive; -1 for none.
fn sensitivity_rank(sensitivity: &str) -> i32 {
    match sensitivity {
        "Public" => 0,
        "Internal" => 1,
        "Confidential" => 2,
        "Restricted" => 3,
        _ => -1,
    }
}

/// `findDataTypeOfColumnName`: the most sensitive type a column's name hints at, the first in
/// the catalog's order among equals.
pub fn data_type_of_column_name(column_name: &str) -> Option<&'static DataTypeInfo> {
    let mut found: Option<&'static DataTypeInfo> = None;
    for info in hinted_data_types(column_name) {
        if found.is_none_or(|known| {
            sensitivity_rank(info.sensitivity) > sensitivity_rank(known.sensitivity)
        }) {
            found = Some(info);
        }
    }
    found
}

/// A column Data Observability saw appear, and what its name says it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewPersonalDataColumn {
    /// `schema.table.column`.
    pub column: String,
    /// The data type's name.
    pub data_type: String,
    /// When it was first seen, as an ISO date.
    pub seen_at: String,
}

/// `findNewPersonalDataColumns`: the new columns of one table whose names say they hold
/// personal data.
pub fn find_new_personal_data_columns(
    table_key: &str,
    column_names: &[String],
    seen_at: DateTime<Utc>,
) -> Vec<NewPersonalDataColumn> {
    column_names
        .iter()
        .filter_map(|name| {
            let info = data_type_of_column_name(name)?;
            PERSONAL_DATA_CATEGORIES
                .contains(&info.category)
                .then(|| NewPersonalDataColumn {
                    column: format!("{table_key}.{name}"),
                    data_type: info.name.to_string(),
                    seen_at: seen_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                })
        })
        .collect()
}

/// `readNewPersonalDataColumns`: the ones still inside the window, the newest first.
pub fn read_new_personal_data_columns(
    raw: Option<&Value>,
    now: DateTime<Utc>,
) -> Vec<NewPersonalDataColumn> {
    let Some(Value::Array(items)) = raw else {
        return Vec::new();
    };
    let since = now.timestamp_millis() - NEW_PERSONAL_DATA_COLUMN_WINDOW_IN_DAYS * 86_400_000;
    let mut kept: Vec<(i64, NewPersonalDataColumn)> = items
        .iter()
        .filter_map(|item| {
            let column = item.get("column")?.as_str()?;
            let data_type = item.get("dataType")?.as_str()?;
            let seen_at = item.get("seenAt")?.as_str()?;
            let at = js_date_parse(seen_at)?;
            (at >= since).then(|| {
                (
                    at,
                    NewPersonalDataColumn {
                        column: column.to_string(),
                        data_type: data_type.to_string(),
                        seen_at: seen_at.to_string(),
                    },
                )
            })
        })
        .collect();
    // `Array.prototype.sort` is stable, as is this: the newest first.
    kept.sort_by_key(|a| std::cmp::Reverse(a.0));
    kept.into_iter().map(|(_, item)| item).collect()
}

/// `mergeNewPersonalDataColumns`: what a store remembers after a collection - a column seen
/// again keeps the day it first appeared.
pub fn merge_new_personal_data_columns(
    previous: Option<&Value>,
    found: &[NewPersonalDataColumn],
    now: DateTime<Utc>,
) -> Vec<NewPersonalDataColumn> {
    let merged = read_new_personal_data_columns(previous, now);
    let known: std::collections::HashSet<&str> =
        merged.iter().map(|item| item.column.as_str()).collect();
    let mut out: Vec<NewPersonalDataColumn> = found
        .iter()
        .filter(|item| !known.contains(item.column.as_str()))
        .cloned()
        .collect();
    out.extend(merged.iter().cloned());
    out.truncate(MAX_NEW_PERSONAL_DATA_COLUMNS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_split_into_words_as_node_split_them() {
        assert_eq!(split_field_name("dateOfBirth"), vec!["date", "of", "birth"]);
        assert_eq!(split_field_name("SSNNumber"), vec!["ssn", "number"]);
        assert_eq!(
            split_field_name("customer_email2"),
            vec!["customer", "email", "2"]
        );
        assert_eq!(field_name_words("card.number"), vec!["card", "number"]);
        assert_eq!(field_name_words("customer.address.city"), vec!["city"]);
        assert_eq!(field_name_words("items[0].email"), vec!["email"]);
    }

    #[test]
    fn a_columns_name_says_what_it_holds() {
        assert_eq!(
            data_type_of_column_name("customer_email").map(|t| t.id),
            Some("email-address")
        );
        assert_eq!(data_type_of_column_name("created_at").map(|t| t.id), None);
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
        let found = find_new_personal_data_columns(
            "public.users",
            &["email".to_string(), "status".to_string()],
            now,
        );
        assert_eq!(
            found,
            vec![NewPersonalDataColumn {
                column: "public.users.email".to_string(),
                data_type: "Email address".to_string(),
                seen_at: "2026-01-01T00:00:00.000Z".to_string(),
            }]
        );
    }

    #[test]
    fn a_column_seen_again_keeps_the_day_it_first_appeared() {
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
        let previous = json!([
            { "column": "public.users.email", "dataType": "Email address", "seenAt": "2025-12-31T00:00:00.000Z" },
            { "column": "public.old.phone", "dataType": "Phone number", "seenAt": "2025-01-01T00:00:00.000Z" },
            { "column": 5 }
        ]);
        let found = find_new_personal_data_columns(
            "public.users",
            &["email".to_string(), "phone".to_string()],
            now,
        );
        let merged = merge_new_personal_data_columns(Some(&previous), &found, now);
        let columns: Vec<(&str, &str)> = merged
            .iter()
            .map(|c| (c.column.as_str(), c.seen_at.as_str()))
            .collect();
        assert_eq!(
            columns,
            vec![
                ("public.users.phone", "2026-01-01T00:00:00.000Z"),
                ("public.users.email", "2025-12-31T00:00:00.000Z"),
            ]
        );
        assert_eq!(sensitivity_rank("Public"), 0);
        assert_eq!(sensitivity_rank("Internal"), 1);
        assert_eq!(sensitivity_rank("Confidential"), 2);
        assert_eq!(sensitivity_rank("Restricted"), 3);
        assert_eq!(sensitivity_rank("Unknown"), -1);
    }
}
