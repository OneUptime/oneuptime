//! JSON the server stores: made so that PostgreSQL takes it, and read back whatever it holds.
//!
//! serde_json reads 127 levels and refuses the next. A request's body may use nearly all of
//! them and is then stored inside something else (a queue job's payload, a row): a document
//! written without complaint that could never be read again. Node had no such limit, and what
//! it stored may nest deeper still. There is also a key that serde_json keeps for itself
//! ([`SERDE_JSON_KEY`]), and people may give any name to what they save.

use serde::de::{
    DeserializeOwned, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor,
};
use serde_json::{ordinary_key, Map, Number, Value};
use std::borrow::Cow;
use std::fmt;

/// How many levels of a stored document are read: what the last of them nests reads as
/// `null`. Twice what a request can send, and little enough for any thread's stack.
pub const STORED_JSON_LEVELS: usize = 256;

/// The key that serde_json keeps for itself (`RawValue`). Where it is the first of an object, a
/// `Value` is not read as the object: the text under it is read as a document of its own in the
/// object's place, and anything else under it fails the whole document.
pub use serde_json::RAW_VALUE_KEY as SERDE_JSON_KEY;

/// Reads `text`, JSON the server stored: fails only where it is no JSON, and never for how
/// deep it nests ([`STORED_JSON_LEVELS`]) or for a key in it ([`SERDE_JSON_KEY`]).
pub fn read_stored_json(text: &str) -> Result<Value, serde_json::Error> {
    let mut json = serde_json::Deserializer::from_str(text);
    // `Levels` keeps the limit in its place: past it nothing is read into, and serde_json
    // skips a value without recursing.
    json.disable_recursion_limit();
    let value = Levels(STORED_JSON_LEVELS).deserialize(&mut json)?;
    json.end()?;
    Ok(value)
}

/// Whether lists and objects nest more than `levels` deep in `value`.
pub fn nests_deeper_than(value: &Value, levels: usize) -> bool {
    let inside = |left: usize| move |value: &Value| nests_deeper_than(value, left);
    match (value, levels.checked_sub(1)) {
        (Value::Array(_) | Value::Object(_), None) => true,
        (Value::Array(items), Some(left)) => items.iter().any(inside(left)),
        (Value::Object(fields), Some(left)) => fields.values().any(inside(left)),
        _ => false,
    }
}

/// Whether an object in `value` has the key that serde_json keeps for itself
/// ([`SERDE_JSON_KEY`]): whoever reads it with serde_json itself reads something else, or nothing.
pub fn has_serde_json_key(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(has_serde_json_key),
        Value::Object(fields) => {
            fields.contains_key(SERDE_JSON_KEY) || fields.values().any(has_serde_json_key)
        }
        _ => false,
    }
}

/// A row that a query answered as JSON, as its record reads it, moments after the year 9999
/// too ([`with_signed_year`]).
pub fn read_stored_row<T: DeserializeOwned>(mut row: Value) -> Result<T, serde_json::Error> {
    let read = T::deserialize(&row);
    if read.is_err() && sign_years(&mut row) {
        return serde_json::from_value(row);
    }
    read
}

/// What follows the year in a moment.
const AFTER_THE_YEAR: &[u8] = b"-00-00T00:00:00";

/// `text` with the sign its year needs, where it is a moment after the year 9999 as PostgreSQL
/// writes one in JSON: `10000-01-01T04:59:00+00:00`. ISO 8601 and JavaScript write such a year
/// with a sign and six digits, and no reader takes it without the sign.
pub fn with_signed_year(text: &str) -> Cow<'_, str> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let (year, rest) = text.split_at(digits);
    let is_moment = rest.len() >= AFTER_THE_YEAR.len()
        && rest
            .bytes()
            .zip(AFTER_THE_YEAR)
            .all(|(byte, form)| match form {
                b'0' => byte.is_ascii_digit(),
                form => byte == *form,
            });
    if (5..=6).contains(&digits) && is_moment {
        Cow::Owned(format!("+{year:0>6}{rest}"))
    } else {
        Cow::Borrowed(text)
    }
}

/// Gives the moments in `value` the sign their years lack. Whether one of them did.
fn sign_years(value: &mut Value) -> bool {
    match value {
        Value::String(text) => {
            let signed = match with_signed_year(text) {
                Cow::Owned(signed) => signed,
                Cow::Borrowed(_) => return false,
            };
            *text = signed;
            true
        }
        Value::Array(items) => items
            .iter_mut()
            .fold(false, |any, item| sign_years(item) | any),
        Value::Object(fields) => fields
            .values_mut()
            .fold(false, |any, field| sign_years(field) | any),
        _ => false,
    }
}

/// What stands for a character PostgreSQL cannot store (`UNSTORABLE_CHARACTER_REPLACEMENT`).
const REPLACEMENT: &str = "\u{FFFD}";

/// `text` as PostgreSQL stores it (`toStorableText`): it takes no null character, in a `text`
/// column or in a `jsonb` one, and refuses the whole statement that holds one. (Half of a
/// surrogate pair, which it does not take either, is never in a Rust text.)
pub fn storable_text(text: &str) -> Cow<'_, str> {
    if text.contains('\0') {
        Cow::Owned(text.replace('\0', REPLACEMENT))
    } else {
        Cow::Borrowed(text)
    }
}

/// Removes null characters (`\0`) from `text` without substituting `U+FFFD`.
/// Used where a domain rule (such as form answers, device names, or instruction files)
/// explicitly strips NUL bytes rather than replacing them.
pub fn strip_nul(text: &str) -> Cow<'_, str> {
    if text.contains('\0') {
        Cow::Owned(text.replace('\0', ""))
    } else {
        Cow::Borrowed(text)
    }
}

/// Removes null characters (`\0`) from every string and object key in `value` without
/// substituting `U+FFFD`.
pub fn strip_nul_json(value: &Value) -> Cow<'_, Value> {
    if is_storable(value) {
        Cow::Borrowed(value)
    } else {
        Cow::Owned(stripped_nul(value))
    }
}

/// Returns `true` if `value` contains a null character (`\0`) in any string value or object key.
pub fn contains_nul(value: &Value) -> bool {
    !is_storable(value)
}

fn stripped_nul(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(strip_nul(text).into_owned()),
        Value::Array(items) => Value::Array(items.iter().map(stripped_nul).collect()),
        Value::Object(fields) => {
            let mut stored = Map::new();
            for (key, value) in fields {
                let name = strip_nul(key);
                let gives_way = matches!(name, Cow::Owned(_)) && fields.contains_key(&*name);
                if !gives_way && !stored.contains_key(&*name) {
                    stored.insert(name.into_owned(), stripped_nul(value));
                }
            }
            Value::Object(stored)
        }
        other => other.clone(),
    }
}

/// `value` as a `jsonb` column stores it (`toStorableJson`): every text and every key
/// [`storable_text`], and [`SERDE_JSON_KEY`] by the name that it is read by, since sqlx reads the
/// column with serde_json itself. A key that was sent so wins over one that only becomes it.
pub fn storable_json(value: &Value) -> Cow<'_, Value> {
    if is_storable(value) && !has_serde_json_key(value) {
        Cow::Borrowed(value)
    } else {
        Cow::Owned(made_storable(value))
    }
}

fn is_storable(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.contains('\0'),
        Value::Array(items) => items.iter().all(is_storable),
        Value::Object(fields) => fields
            .iter()
            .all(|(key, value)| !key.contains('\0') && is_storable(value)),
        Value::Null | Value::Bool(_) | Value::Number(_) => true,
    }
}

fn made_storable(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(storable_text(text).into_owned()),
        Value::Array(items) => Value::Array(items.iter().map(made_storable).collect()),
        Value::Object(fields) => {
            let mut stored = Map::new();
            for (key, value) in fields {
                let name = if key == SERDE_JSON_KEY {
                    Cow::Owned(ordinary_key(key.clone()))
                } else {
                    storable_text(key)
                };
                let gives_way = matches!(name, Cow::Owned(_)) && fields.contains_key(&*name);
                if !gives_way && !stored.contains_key(&*name) {
                    stored.insert(name.into_owned(), made_storable(value));
                }
            }
            Value::Object(stored)
        }
        other => other.clone(),
    }
}

/// Reads a value whose lists and objects may nest this many levels.
struct Levels(usize);

impl<'de> DeserializeSeed<'de> for Levels {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, json: D) -> Result<Value, D::Error> {
        json.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Levels {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(Number::from_f64(value).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_string()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Value, A::Error> {
        let Some(left) = self.0.checked_sub(1) else {
            while list.next_element::<IgnoredAny>()?.is_some() {}
            return Ok(Value::Null);
        };
        let mut items = Vec::new();
        while let Some(item) = list.next_element_seed(Self(left))? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<Value, A::Error> {
        let Some(left) = self.0.checked_sub(1) else {
            while object.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            return Ok(Value::Null);
        };
        let mut entries = Map::new();
        while let Some(key) = object.next_key::<String>()? {
            entries.insert(ordinary_key(key), object.next_value_seed(Self(left))?);
        }
        Ok(Value::Object(entries))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_year_after_9999_gets_its_sign() {
        for (stored, signed) in [
            ("10000-01-01T04:59:00+00:00", "+010000-01-01T04:59:00+00:00"),
            (
                "10000-01-01T04:59:00.123456+00:00",
                "+010000-01-01T04:59:00.123456+00:00",
            ),
            ("10000-01-01T04:59:00", "+010000-01-01T04:59:00"),
            (
                "275760-09-13T00:00:00+00:00",
                "+275760-09-13T00:00:00+00:00",
            ),
        ] {
            assert_eq!(with_signed_year(stored), signed);
        }
        for other in [
            "9999-12-31T23:59:00+00:00",
            "+010000-01-01T04:59:00.000Z",
            "10000-01-01",
            "10000-1-01T04:59:00+00:00",
            "1000000-01-01T04:59:00+00:00",
            "10000 reasons to call",
            "é",
            "",
        ] {
            assert_eq!(with_signed_year(other), other);
        }
    }

    /// A moment as its readers take one: a year of more than four digits only with its sign.
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(try_from = "String")]
    struct Moment(String);

    impl TryFrom<String> for Moment {
        type Error = String;

        fn try_from(text: String) -> Result<Self, String> {
            if text.starts_with('+') || text.find('-') == Some(4) {
                Ok(Self(text))
            } else {
                Err(format!("no moment: {text}"))
            }
        }
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Row {
        name: String,
        ends: Vec<Moment>,
    }

    #[test]
    fn a_row_is_read_with_its_moments_after_the_year_9999() -> TestResult {
        let far = "10000-01-01T04:59:00+00:00";
        let near = "2026-12-24T16:00:00+00:00";
        let read: Row = read_stored_row(json!({"name": "Holidays", "ends": [near, far]}))?;
        assert_eq!(
            read,
            Row {
                name: "Holidays".to_string(),
                ends: vec![
                    Moment(near.to_string()),
                    Moment("+010000-01-01T04:59:00+00:00".to_string()),
                ],
            }
        );
        // What can be read as it is keeps its texts as they are.
        let read: Row = read_stored_row(json!({"name": far, "ends": [near]}))?;
        assert_eq!(read.name, far);
        for unreadable in [
            json!({"name": "Holidays", "ends": ["infinity"]}),
            json!({"ends": [far]}),
            json!(null),
        ] {
            assert!(read_stored_row::<Row>(unreadable).is_err());
        }
        Ok(())
    }

    /// `inner` inside `levels` objects, as text.
    fn nested(levels: usize, inner: &str) -> String {
        format!("{}{inner}{}", r#"{"a":"#.repeat(levels), "}".repeat(levels))
    }

    /// What `levels` levels of `"a"` hold.
    fn inside(mut value: &Value, levels: usize) -> Option<&Value> {
        for _ in 0..levels {
            value = value.get("a")?;
        }
        Some(value)
    }

    #[test]
    fn a_document_serde_json_refuses_for_its_depth_is_read_whole() -> TestResult {
        let leaf = r#"{"text":"é\n","list":[1,-2,2.5,true,null,[]],"big":18446744073709551615}"#;
        // The leaf has three levels of its own.
        for levels in [0, 1, 124, 125, 127, 128, 200, STORED_JSON_LEVELS - 3] {
            let text = nested(levels, leaf);
            let read = read_stored_json(&text)?;
            assert_eq!(
                inside(&read, levels),
                Some(&serde_json::from_str::<Value>(leaf)?),
                "{levels} levels"
            );
            // And it is written as it was read.
            assert_eq!(read_stored_json(&serde_json::to_string(&read)?)?, read);
        }
        Ok(())
    }

    /// serde_json keeps one key for itself. Where it stands first in an object, `Value` reads the
    /// text under it as a document of its own, and refuses the whole for anything else there. Here
    /// it only loses its `$`.
    #[test]
    fn a_key_that_serde_json_keeps_for_itself_is_read_as_any_other() -> TestResult {
        let ordinary = ordinary_key(SERDE_JSON_KEY.to_string());
        for under_it in ["5", r#""[1,2]""#, r#""no document""#, r#"{"a":1}"#, "null"] {
            let object = format!(r#"{{"{SERDE_JSON_KEY}":{under_it},"z":[1]}}"#);
            for text in [
                object.clone(),
                format!("[{object},{object}]"),
                nested(200, &object),
            ] {
                let read = serde_json::to_string(&read_stored_json(&text)?)?;
                assert_eq!(read, text.replace(SERDE_JSON_KEY, &ordinary));
            }
        }
        Ok(())
    }

    #[test]
    fn what_serde_json_cannot_read_again_is_told() -> TestResult {
        let (flat, deep) = (json!([1, {}]), serde_json::from_str(&nested(124, "[]"))?);
        assert!(!nests_deeper_than(&json!("text"), 0));
        assert!(nests_deeper_than(&flat, 1) && !nests_deeper_than(&flat, 2));
        assert!(nests_deeper_than(&deep, 124) && !nests_deeper_than(&deep, 125));
        let named = |key: &str| json!([{ "a": 1, "z": [{ "a": {}, key: null }] }]);
        assert!(has_serde_json_key(&named(SERDE_JSON_KEY)));
        assert!(!has_serde_json_key(&named("$serde_json::private::Number")));
        Ok(())
    }

    /// PostgreSQL writes a number with all its digits.
    #[test]
    fn the_largest_number_is_read_from_all_its_digits() -> TestResult {
        for largest in [f64::MAX, f64::MIN] {
            let digits = format!("{largest}");
            assert!(digits.len() >= 309, "{digits}");
            assert_eq!(read_stored_json(&digits)?, json!(largest));
        }
        Ok(())
    }

    #[test]
    fn what_nests_deeper_than_is_read_is_null_and_harms_nothing() -> TestResult {
        let read = read_stored_json(&nested(STORED_JSON_LEVELS + 1, "1"))?;
        assert_eq!(inside(&read, STORED_JSON_LEVELS), Some(&Value::Null));

        // A hundred times what a thread's stack holds of them, beside something shallow.
        let levels = 200_000;
        let text = format!(
            r#"{{"deep":{}{},"near":[1]}}"#,
            "[".repeat(levels),
            "]".repeat(levels)
        );
        let read = read_stored_json(&text)?;
        assert_eq!(read["near"], json!([1]));
        assert!(read["deep"].is_array());
        Ok(())
    }

    #[test]
    fn a_null_character_is_replaced_in_texts_and_keys_at_any_depth() {
        let sent = json!({
            "query\0": "line one\0line two",
            "keep\u{FFFD}": "original",
            "keep\0": "colliding",
            "nested": [{ "a\0b": ["c\0d", 1, null, true] }],
        });
        assert_eq!(
            *storable_json(&sent),
            json!({
                "query\u{FFFD}": "line one\u{FFFD}line two",
                "keep\u{FFFD}": "original",
                "nested": [{ "a\u{FFFD}b": ["c\u{FFFD}d", 1, null, true] }],
            })
        );
        // What PostgreSQL takes as it is, is not copied.
        let plain = json!({ "a": ["\u{FFFD}", 1.5, { "b": null }] });
        assert!(matches!(storable_json(&plain), Cow::Borrowed(_)));
        assert!(matches!(storable_text("plain"), Cow::Borrowed(_)));
    }

    /// What a row holds is read by sqlx too, with serde_json itself. That reads the text under this
    /// key as JSON of its own: as many levels deep again, and not at all where it is none.
    #[test]
    fn serde_jsons_own_key_is_stored_and_read_as_any_other() -> TestResult {
        let sent = json!({ "a": [{ SERDE_JSON_KEY: "[1", "b": 2 }] });
        let stored = storable_json(&sent);
        assert!(!stored.to_string().contains(SERDE_JSON_KEY), "{stored}");
        let texts = |value: &Value| value["a"][0].as_object().map(Map::len);
        assert_eq!(texts(&stored), Some(2));
        for levels in [0, 200] {
            let read = read_stored_json(&nested(levels, &sent.to_string()))?;
            assert_eq!(inside(&read, levels), Some(&*stored), "{levels} levels");
        }
        Ok(())
    }

    #[test]
    fn what_is_no_json_is_refused_at_any_depth() {
        for text in ["", "{", "[1,]", "{} x"] {
            assert!(read_stored_json(text).is_err(), "{text}");
        }
        assert!(read_stored_json(&nested(140, "nope")).is_err());
        assert!(read_stored_json(&format!("{} x", nested(140, "1"))).is_err());
        assert!(read_stored_json(&nested(300, "[1")).is_err());
    }
}
