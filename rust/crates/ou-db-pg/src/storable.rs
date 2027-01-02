//! PostgreSQL bind wrappers that guarantee NUL-free text and JSON values (#21751), and the one
//! that JSON is read back with.
//!
//! PostgreSQL refuses any `text` or `jsonb` statement containing `U+0000`. Constructing
//! [`StorableText`] or [`StorableJson`] runs [`ou_wire::storable_text`] / [`ou_wire::storable_json`]
//! once so hand-written SQL queries can bind them directly without ad-hoc NUL stripping.

use ou_wire::{
    nests_deeper_than, read_stored_json, storable_json, storable_text, STORED_JSON_LEVELS,
};
use serde::Serialize;
use serde_json::Value;
use sqlx::encode::IsNull;
use sqlx::error::BoxDynError;
use sqlx::postgres::{PgArgumentBuffer, PgHasArrayType, PgRow, PgTypeInfo, PgValueRef};
use sqlx::{Decode, Encode, Postgres, Row, Type};
use std::borrow::Cow;
use std::fmt;
use std::ops::Deref;
use uuid::Uuid;

/// A UTF-8 string guaranteed to contain no `U+0000` characters, safe to bind to PostgreSQL
/// `text` / `varchar` / `text[]` parameters.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct StorableText(String);

impl StorableText {
    /// Cleans `text` via [`ou_wire::storable_text`] (replacing any `\0` with `U+FFFD`).
    pub fn new(text: impl AsRef<str>) -> Self {
        Self(storable_text(text.as_ref()).into_owned())
    }

    /// Cleans an owned `String` without cloning when it already contains no `\0`.
    pub fn from_owned(text: String) -> Self {
        match storable_text(&text) {
            Cow::Borrowed(_) => Self(text),
            Cow::Owned(cleaned) => Self(cleaned),
        }
    }

    /// Cleans `text` and truncates to at most `max_chars` Unicode scalar values.
    pub fn truncated_chars(text: &str, max_chars: usize) -> Self {
        let cleaned = storable_text(text);
        let truncated: String = cleaned.chars().take(max_chars).collect();
        Self(truncated)
    }

    /// Borrows the cleaned string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Unwraps the cleaned `String`.
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl Deref for StorableText {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<str> for StorableText {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StorableText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for StorableText {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for StorableText {
    fn from(value: String) -> Self {
        Self::from_owned(value)
    }
}

impl Type<Postgres> for StorableText {
    fn type_info() -> PgTypeInfo {
        <str as Type<Postgres>>::type_info()
    }

    fn compatible(ty: &PgTypeInfo) -> bool {
        <str as Type<Postgres>>::compatible(ty)
    }
}

impl PgHasArrayType for StorableText {
    fn array_type_info() -> PgTypeInfo {
        <&str as PgHasArrayType>::array_type_info()
    }

    fn array_compatible(ty: &PgTypeInfo) -> bool {
        <&str as PgHasArrayType>::array_compatible(ty)
    }
}

impl<'q> Encode<'q, Postgres> for StorableText {
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        <&str as Encode<'q, Postgres>>::encode(self.0.as_str(), buf)
    }
}

/// A JSON value guaranteed to contain no `U+0000` characters in any string or object key,
/// safe to bind directly to PostgreSQL `jsonb` parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorableJson(Value);

impl StorableJson {
    /// Cleans `value` recursively via [`ou_wire::storable_json`].
    pub fn new(value: &Value) -> Self {
        Self(storable_json(value).into_owned())
    }

    /// Cleans an owned `Value` without cloning when it already contains no `\0`.
    pub fn from_owned(value: Value) -> Self {
        match storable_json(&value) {
            Cow::Borrowed(_) => Self(value),
            Cow::Owned(cleaned) => Self(cleaned),
        }
    }

    /// Serializes `value` to JSON and cleans every string and key via [`ou_wire::storable_json`].
    pub fn from_serializable<T: Serialize>(value: &T) -> Result<Self, serde_json::Error> {
        Ok(Self::from_owned(serde_json::to_value(value)?))
    }

    /// Borrows the cleaned JSON value.
    pub fn as_value(&self) -> &Value {
        &self.0
    }

    /// Unwraps the cleaned JSON `Value`.
    pub fn into_inner(self) -> Value {
        self.0
    }

    /// Serializes the cleaned JSON to a NUL-free string (for `UNNEST($n::text[])` `::jsonb` casts).
    pub fn to_json_string(&self) -> String {
        self.0.to_string()
    }
}

impl Deref for StorableJson {
    type Target = Value;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<Value> for StorableJson {
    fn as_ref(&self) -> &Value {
        &self.0
    }
}

impl Type<Postgres> for StorableJson {
    fn type_info() -> PgTypeInfo {
        <sqlx::types::Json<Value> as Type<Postgres>>::type_info()
    }

    fn compatible(ty: &PgTypeInfo) -> bool {
        <sqlx::types::Json<Value> as Type<Postgres>>::compatible(ty)
    }
}

impl<'q> Encode<'q, Postgres> for StorableJson {
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        <sqlx::types::Json<&Value> as Encode<'q, Postgres>>::encode(sqlx::types::Json(&self.0), buf)
    }
}

/// What a `json` or `jsonb` column holds, for the rows of a hand-written query
/// (`row.try_get::<Option<StoredJson>, _>(..)`). A column that people write anything into is read
/// as this one: a `Value` fails the query's row for how deep it nests and for one key in it
/// ([`ou_wire::read_stored_json`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredJson(pub Value);

impl Type<Postgres> for StoredJson {
    fn type_info() -> PgTypeInfo {
        <sqlx::types::Json<Value> as Type<Postgres>>::type_info()
    }

    fn compatible(ty: &PgTypeInfo) -> bool {
        <sqlx::types::Json<Value> as Type<Postgres>>::compatible(ty)
    }
}

impl<'r> Decode<'r, Postgres> for StoredJson {
    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
        let StoredJsonText(text) = StoredJsonText::decode(value)?;
        Ok(Self(read_stored_json(text)?))
    }
}

/// The text of what a `json` or `jsonb` column holds, for who looks at it before it is read as
/// [`StoredJson`]. serde_json's own `&RawValue` refuses some of what people may have written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredJsonText<'r>(pub &'r str);

impl Type<Postgres> for StoredJsonText<'_> {
    fn type_info() -> PgTypeInfo {
        StoredJson::type_info()
    }

    fn compatible(ty: &PgTypeInfo) -> bool {
        StoredJson::compatible(ty)
    }
}

impl<'r> Decode<'r, Postgres> for StoredJsonText<'r> {
    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
        let sent = value.as_str()?;
        // PostgreSQL writes a version before the text of a `jsonb` that it sends as binary.
        Ok(Self(sent.strip_prefix('\u{1}').unwrap_or(sent)))
    }
}

/// What `read` made of one of the rows that were read together, or `None` where that row cannot be
/// read: it is logged with its `id` and left out, so that the others do not fail with it.
pub fn one_of_many<T>(
    what: &'static str,
    id: Option<Uuid>,
    read: Result<T, sqlx::Error>,
) -> Option<T> {
    read.map_err(|error| {
        tracing::error!(
            what,
            id = id.map(tracing::field::display),
            %error,
            "A row cannot be read from the database, and is left out. The others go on without it."
        );
    })
    .ok()
}

/// The JSON in `column` of `row`, for what writes it back changed or moves it elsewhere: `Null` for
/// nothing, and an error where it cannot be read, or not all of it ([`STORED_JSON_LEVELS`]).
pub fn read_whole_json(row: &PgRow, column: &str) -> Result<Value, sqlx::Error> {
    let stored = row.try_get::<Option<StoredJson>, _>(column)?;
    let json = stored.map_or(Value::Null, |StoredJson(json)| json);
    if nests_deeper_than(&json, STORED_JSON_LEVELS - 1) {
        return Err(sqlx::Error::ColumnDecode {
            index: column.to_string(),
            source: "it nests too deep to be read whole".into(),
        });
    }
    Ok(json)
}

/// [`read_whole_json`] of one of the rows that were read together, and `None` where it fails: that
/// row stays as it is, and is logged as [`one_of_many`] does.
pub fn whole_json(row: &PgRow, column: &str, what: &'static str, id: Uuid) -> Option<Value> {
    one_of_many(what, Some(id), read_whole_json(row, column))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn storable_text_and_json_replace_nul_with_replacement_char() {
        let text = StorableText::new("a\0b");
        assert_eq!(text.as_str(), "a\u{FFFD}b");
        let clean = StorableText::from_owned("plain".to_string());
        assert_eq!(clean.as_str(), "plain");
        let cut = StorableText::truncated_chars("ab\0cd", 4);
        assert_eq!(cut.as_str(), "ab\u{FFFD}c");

        let val = json!({ "k\0ey": ["x\0y", { "nested": "z\0" }] });
        let stored = StorableJson::new(&val);
        assert_eq!(
            stored.as_value(),
            &json!({ "k\u{FFFD}ey": ["x\u{FFFD}y", { "nested": "z\u{FFFD}" }] })
        );
        assert!(!stored.to_json_string().contains("\\u0000"));
    }
}
