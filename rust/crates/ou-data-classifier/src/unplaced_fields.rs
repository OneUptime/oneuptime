//! The fields a scan cannot place, described without their values (Node's `UnplacedFields.ts`).
//!
//! A column or a document field whose name hints at no data type and whose values matched no
//! detector is not known to be safe: it can be a customer's own identifier, a code nobody wrote a
//! detector for, a column named in another language. When the project's Enable AI is on, OneUptime
//! AI is asked what such a field holds - and is told only:
//!
//! - the field's name, and the names of the fields beside it;
//! - the shapes of its values: every letter written as "a" or "A", every digit as "9", the rest as
//!   it is - "AB-1234" is "AA-9999" - the most common ones first, each with its share of the values;
//! - how many values were read, and how long they are on average.
//!
//! Never a value: a shape says what a value looks like, never what it is. A shape a probe sends is
//! read again here ([`is_value_shape`]), so a value cannot reach a prompt dressed as one.
//!
//! Not every unplaced field is worth asking about: free text has its own classification; a field
//! with fewer than [`MIN_UNPLACED_VALUES`] values says too little; small whole numbers and true or
//! false are not data anyone protects; and a field named as bookkeeping is left alone.

use crate::content_fields::DataStoreLocationKind;
use crate::field_value::FieldValue;
use crate::js::{JsStr, JsString};
use crate::regexp::unicode::{is_decimal_digit, is_letter};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The fewest non-empty values a field needs before it is asked about.
pub const MIN_UNPLACED_VALUES: usize = 5;

/// The most values of one field whose shapes are read.
pub const MAX_SHAPED_VALUES: usize = 1_000;

/// The most shapes a field is described with.
pub const MAX_FIELD_SHAPES: usize = 6;

/// The longest shape a field is described with, in characters.
pub const MAX_SHAPE_LENGTH: usize = 40;

/// The most neighbours named beside a field.
pub const MAX_FIELD_NEIGHBOURS: usize = 20;

/// The longest neighbour's name.
pub const MAX_NEIGHBOUR_LENGTH: usize = 100;

/// The longest location a field is described at.
pub const MAX_UNPLACED_LOCATION_LENGTH: usize = 500;

/// The most unplaced fields one scan keeps.
pub const MAX_UNPLACED_FIELDS_PER_SCAN: usize = 200;

/// Above this average length a field is free text, not one kind of value.
const FREE_TEXT_AVERAGE_LENGTH: f64 = 80.0;

/// The most digits of a small number: whole numbers below 1,000,000 are counts and ids, not
/// protected data.
const SMALL_NUMBER_LIMIT: i64 = 1_000_000;

/// What a shape cut at [`MAX_SHAPE_LENGTH`] ends with.
const SHAPE_CUT: char = '…';

/// The last word of a field's name that makes it bookkeeping: created_at, order_id, row_version.
const BOOKKEEPING_WORDS: &[&str] = &[
    "id",
    "ids",
    "uuid",
    "guid",
    "pk",
    "fk",
    "at",
    "on",
    "timestamp",
    "ts",
    "created",
    "updated",
    "modified",
    "deleted",
    "version",
    "revision",
    "status",
    "state",
    "type",
    "kind",
    "count",
    "total",
    "enabled",
    "active",
    "flag",
    "order",
    "index",
    "position",
    "sort",
    "rank",
];

/// A shape of a field's values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnplacedValueShape {
    /// The shape.
    pub shape: String,
    /// The share of the field's values with it, from 0 to 1.
    pub share: f64,
}

/// A field the scan could not place.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnplacedField {
    /// Where the field is, as a finding there would name it.
    pub location: String,
    /// What kind of place that is.
    pub location_kind: String,
    /// The other fields of the same table or record, by name.
    pub neighbours: Vec<String>,
    /// The shapes of its values, the most common first.
    pub shapes: Vec<UnplacedValueShape>,
    /// How many values were read.
    pub value_count: usize,
    /// How long they are on average, in UTF-16 code units.
    pub average_length: f64,
}

/// How a character's case is written.
enum Case {
    Upper,
    Lower,
    None,
}

fn case_of(character: char) -> Case {
    let upper: String = character.to_uppercase().collect();
    let lower: String = character.to_lowercase().collect();
    if upper == lower {
        Case::None
    } else if upper.chars().eq([character]) {
        Case::Upper
    } else {
        Case::Lower
    }
}

/// A value's shape: a letter that has a case as "A" or "a", one that has none (Chinese, Japanese)
/// as "a", a digit as "9", a tab or a line break as a space, and every other character as itself.
/// At most [`MAX_SHAPE_LENGTH`] characters, and an ellipsis when it was longer.
pub fn value_shape(value: &str) -> String {
    let mut shape = String::new();
    for (length, character) in value.chars().enumerate() {
        if length >= MAX_SHAPE_LENGTH {
            shape.push(SHAPE_CUT);
            break;
        }
        shape.push(match (case_of(character), character) {
            (_, character) if is_decimal_digit(u32::from(character)) => '9',
            (Case::Upper, _) => 'A',
            (Case::Lower, _) => 'a',
            (Case::None, character) if is_letter(u32::from(character)) => 'a',
            (Case::None, '\t' | '\n' | '\r') => ' ',
            (Case::None, character) => character,
        });
    }
    shape
}

/// Whether a text is a shape and nothing more: no letter but "A" and "a", no digit but "9", an
/// ellipsis only at its end, and no longer than a shape is cut to. A probe's shapes are read with
/// it.
pub fn is_value_shape(text: &str) -> bool {
    let length = text.chars().count();
    (1..=MAX_SHAPE_LENGTH + 1).contains(&length)
        && text
            .chars()
            .enumerate()
            .all(|(index, character)| match character {
                SHAPE_CUT => index + 1 == length && index == MAX_SHAPE_LENGTH,
                'A' | 'a' | '9' => true,
                '\t' | '\n' | '\r' => false,
                _ => {
                    let code_point = u32::from(character);
                    matches!(case_of(character), Case::None)
                        && !is_letter(code_point)
                        && !is_decimal_digit(code_point)
                }
            })
}

/// The words of a field's name: "billing.customerRef" is billing, customer, ref.
fn name_words(path: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    for character in path.chars() {
        if matches!(character, '_' | '-' | '.' | ' ' | '[' | ']' | '/' | ':') {
            words.push(std::mem::take(&mut word));
            continue;
        }
        // customerRef: a capital after a lower-case letter starts a word.
        let is_capital = !character.to_lowercase().eq([character]);
        let follows_a_small_letter = word
            .chars()
            .next_back()
            .is_some_and(|last| !last.to_uppercase().eq([last]));
        if is_capital && follows_a_small_letter {
            words.push(std::mem::take(&mut word));
        }
        word.push(character);
    }
    words.push(word);
    words.retain(|word| !word.is_empty());
    words.iter().map(|word| word.to_lowercase()).collect()
}

/// Whether a field is named as bookkeeping: its last word is an id, a time, a status.
pub fn is_bookkeeping_field(path: &str) -> bool {
    let own_name = path.rsplit('.').next().unwrap_or(path);
    let words = name_words(own_name);
    words
        .last()
        .is_some_and(|last| BOOKKEEPING_WORDS.contains(&last.as_str()))
        || (words.len() > 1 && words.first().is_some_and(|first| first == "is"))
}

fn is_small_whole_number(value: JsStr<'_>) -> bool {
    let number = crate::validators::number_of(value);
    (1..=7).contains(&value.len()) && (0..SMALL_NUMBER_LIMIT).contains(&number)
}

/// The names of a field's neighbours as the field's own table or record names them:
/// "public.users.email" beside "public.users.kundennr" is "email". At most
/// [`MAX_FIELD_NEIGHBOURS`], the field itself left out.
pub fn neighbour_names(path: &str, neighbours: &[&str]) -> Vec<String> {
    let parent = path.rfind('.').map_or("", |separator| &path[..=separator]);
    let mut names: Vec<String> = Vec::new();
    for neighbour in neighbours {
        if names.len() >= MAX_FIELD_NEIGHBOURS {
            break;
        }
        if neighbour.is_empty() || *neighbour == path {
            continue;
        }
        let name = JsString::from(neighbour.strip_prefix(parent).unwrap_or(neighbour));
        let name = name.as_js().slice_to(MAX_NEIGHBOUR_LENGTH).to_string();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// `Math.round(number * scale) / scale`
fn rounded(number: f64, scale: f64) -> f64 {
    (number * scale).round() / scale
}

/// One field the scan could not place, described for OneUptime AI - or none when it is not worth
/// asking about.
pub fn describe_unplaced_field(
    path: &str,
    values: &[FieldValue],
    neighbours: &[&str],
    location_kind: &str,
) -> Option<UnplacedField> {
    if path.is_empty()
        || path.encode_utf16().count() > MAX_UNPLACED_LOCATION_LENGTH
        || is_bookkeeping_field(path)
    {
        return None;
    }
    let mut texts: Vec<JsString> = Vec::new();
    let mut booleans = 0;
    for value in values {
        if texts.len() >= MAX_SHAPED_VALUES {
            break;
        }
        booleans += usize::from(matches!(value, FieldValue::Bool(_)));
        texts.extend(value.to_scannable());
    }
    if texts.len() < MIN_UNPLACED_VALUES || booleans > texts.len() {
        return None;
    }
    let count = texts.len() as f64;
    let total: usize = texts.iter().map(|text| text.as_js().len()).sum();
    let average_length = total as f64 / count;
    if average_length > FREE_TEXT_AVERAGE_LENGTH
        || texts.iter().all(|text| is_small_whole_number(text.as_js()))
    {
        return None;
    }
    let mut counts: Vec<(JsString, usize)> = Vec::new();
    let mut places = std::collections::HashMap::new();
    for text in &texts {
        let shape = JsString::from(value_shape(&text.to_string()));
        let at = *places.entry(shape.clone()).or_insert_with(|| {
            counts.push((shape, 0));
            counts.len() - 1
        });
        if let Some((_, count)) = counts.get_mut(at) {
            *count += 1;
        }
    }
    // The most common first, and of two as common the first in order.
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.units().cmp(b.0.units())));
    Some(UnplacedField {
        location: path.to_string(),
        location_kind: location_kind.to_string(),
        neighbours: neighbour_names(path, neighbours),
        shapes: counts
            .into_iter()
            .take(MAX_FIELD_SHAPES)
            .map(|(shape, times)| UnplacedValueShape {
                shape: shape.to_string(),
                share: rounded(times as f64 / count, 100.0),
            })
            .collect(),
        value_count: texts.len(),
        average_length: rounded(average_length, 10.0),
    })
}

/// What identifies the description of a field: its location and its shapes. A field asked about
/// once is not asked about again while it looks the same.
pub fn unplaced_field_signature(field: &UnplacedField) -> String {
    let parts: Vec<&str> = std::iter::once(field.location.as_str())
        .chain(field.shapes.iter().map(|shape| shape.shape.as_str()))
        .collect();
    parts.join("|")
}

/// A number from 0 to `max`.
fn read_bounded_number(value: Option<&Value>, max: f64) -> Option<f64> {
    value?
        .as_f64()
        .filter(|number| (0.0..=max).contains(number))
}

/// Unplaced fields as a probe sends them or a store keeps them, read again: at most
/// [`MAX_UNPLACED_FIELDS_PER_SCAN`], each location and name held to its length, each shape a shape
/// ([`is_value_shape`]) with its share - and a field with no shape left, or whose place is none of
/// [`DataStoreLocationKind::ALL`], left out.
pub fn read_unplaced_fields(value: &Value) -> Vec<UnplacedField> {
    let items = value.as_array().map(Vec::as_slice).unwrap_or_default();
    items
        .iter()
        .take(MAX_UNPLACED_FIELDS_PER_SCAN)
        .filter_map(|item| {
            let raw = item.as_object()?;
            let list = |key: &str| {
                raw.get(key)
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default()
            };
            let value_count = read_bounded_number(raw.get("valueCount"), MAX_SHAPED_VALUES as f64)?;
            let average_length =
                read_bounded_number(raw.get("averageLength"), FREE_TEXT_AVERAGE_LENGTH)?;
            let location = raw.get("location")?.as_str().filter(|location| {
                (1..=MAX_UNPLACED_LOCATION_LENGTH).contains(&location.encode_utf16().count())
            })?;
            let location_kind = DataStoreLocationKind::named(raw.get("locationKind")?.as_str()?)?;
            let shapes: Vec<UnplacedValueShape> = list("shapes")
                .iter()
                .take(MAX_FIELD_SHAPES)
                .filter_map(|shape| {
                    Some(UnplacedValueShape {
                        share: read_bounded_number(shape.get("share"), 1.0)?,
                        shape: shape
                            .get("shape")?
                            .as_str()
                            .filter(|text| is_value_shape(text))?
                            .to_string(),
                    })
                })
                .collect();
            let neighbours = list("neighbours")
                .iter()
                .filter_map(Value::as_str)
                .filter(|name| !name.is_empty())
                .take(MAX_FIELD_NEIGHBOURS)
                .map(|name| {
                    JsString::from(name)
                        .as_js()
                        .slice_to(MAX_NEIGHBOUR_LENGTH)
                        .to_string()
                })
                .collect();
            (!shapes.is_empty()).then(|| UnplacedField {
                location: location.to_string(),
                location_kind: location_kind.as_str().to_string(),
                neighbours,
                shapes,
                value_count: value_count as usize,
                average_length,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_shape_says_what_a_value_looks_like_and_never_what_it_is() {
        for (value, shape) in [
            ("AB-1234", "AA-9999"),
            ("kim@acme.example", "aaa@aaaa.aaaaaaa"),
            ("張ß٣\tx", "aa9 a"),
            ("", ""),
        ] {
            assert_eq!(value_shape(value), shape);
            assert_eq!(is_value_shape(shape), !shape.is_empty());
        }
        let long = value_shape(&"x1".repeat(40));
        assert_eq!(long.chars().count(), MAX_SHAPE_LENGTH + 1);
        assert!(is_value_shape(&long));
        for text in ["AB", "kim", "12", "9\n", "a…", "張"] {
            assert!(!is_value_shape(text), "{text}");
        }
    }

    #[test]
    fn a_field_is_described_by_its_shapes_and_its_neighbours() {
        let values: Vec<FieldValue> = ["K-100", "K-200", "L-3", "K-400", "K-5000", "x"]
            .map(FieldValue::from)
            .to_vec();
        let field = describe_unplaced_field(
            "public.users.kundennr",
            &values,
            &[
                "public.users.kundennr",
                "public.users.email",
                "other",
                "public.users.email",
            ],
            "Column",
        );
        assert_eq!(
            field.as_ref().map(unplaced_field_signature).as_deref(),
            Some("public.users.kundennr|A-999|A-9|A-9999|a")
        );
        assert_eq!(
            field.map(|field| (field.neighbours, field.value_count, field.average_length)),
            Some((vec!["email".to_string(), "other".to_string()], 6, 4.2))
        );
        for path in ["", "users.created_at", "users.isActive", "orderId"] {
            assert!(
                describe_unplaced_field(path, &values, &[], "Column").is_none(),
                "{path}"
            );
        }
        assert!(describe_unplaced_field("ref", &values[..4], &[], "Column").is_none());
        let numbers = vec![FieldValue::Number(12.0); 9];
        assert!(describe_unplaced_field("ref", &numbers, &[], "Column").is_none());
        let flags = vec![FieldValue::Bool(true); 9];
        assert!(describe_unplaced_field("ref", &flags, &[], "Column").is_none());
    }

    #[test]
    fn what_a_probe_sends_is_read_again() {
        let sent = json!([
            {"location": "a.b", "locationKind": "Column", "valueCount": 7.9, "averageLength": 4.5,
             "neighbours": ["c", "", 3, "d"],
             "shapes": [{"shape": "AA-99", "share": 0.5}, {"shape": "kim", "share": 0.5},
                        {"shape": "a", "share": 2}]},
            {"location": "a.c", "locationKind": "Column", "valueCount": 7, "averageLength": 4,
             "shapes": [{"shape": "secret", "share": 1}]},
            {"location": "a.d", "locationKind": "Other", "valueCount": 7, "averageLength": 4,
             "shapes": [{"shape": "a", "share": 1}]},
            "x",
        ]);
        let read = read_unplaced_fields(&sent);
        assert_eq!(
            read,
            [UnplacedField {
                location: "a.b".to_string(),
                location_kind: "Column".to_string(),
                neighbours: vec!["c".to_string(), "d".to_string()],
                shapes: vec![UnplacedValueShape {
                    shape: "AA-99".to_string(),
                    share: 0.5
                }],
                value_count: 7,
                average_length: 4.5,
            }]
        );
        assert!(read_unplaced_fields(&json!({})).is_empty());
    }

    #[test]
    fn a_field_is_read_again_from_every_kind_of_place() {
        let values = ["K-100", "K-200", "K-300", "K-400", "K-500"].map(FieldValue::from);
        for kind in DataStoreLocationKind::ALL {
            let field = describe_unplaced_field("crm.kundennr", &values, &[], kind.as_str());
            assert!(field.is_some(), "{kind}");
            let read = read_unplaced_fields(&json!([field]));
            assert_eq!(read.first(), field.as_ref(), "{kind}");
        }
    }
}
