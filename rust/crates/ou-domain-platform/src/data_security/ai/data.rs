//! The JSON OneUptime AI is sent, written as Node writes it: each object's keys in the order they
//! were put in (`JSON.stringify`), and sorted when it is hashed (`toStableJsonText` of
//! `Types/DataSecurity/DataSecurityAi.ts` at `9d77202ce4e`).

use serde_json::{Map, Number, Value};

/// A JSON value whose objects keep their keys in the order they were put in.
#[derive(Debug, Clone, PartialEq)]
pub enum Data {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number.
    Number(f64),
    /// A text.
    Text(String),
    /// A list.
    List(Vec<Data>),
    /// An object, its keys in their order.
    Object(Vec<(String, Data)>),
}

impl Data {
    /// A text.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    /// A whole number.
    pub fn int(value: i64) -> Self {
        // As JavaScript holds it: a double.
        #[allow(clippy::cast_precision_loss)]
        Self::Number(value as f64)
    }

    /// A list of texts.
    pub fn texts<S: AsRef<str>>(texts: &[S]) -> Self {
        Self::List(
            texts
                .iter()
                .map(|text| Self::text(text.as_ref()))
                .collect(),
        )
    }

    /// An object of `fields`, in their order.
    pub fn object<K: Into<String>>(fields: Vec<(K, Data)>) -> Self {
        Self::Object(
            fields
                .into_iter()
                .map(|(key, value)| (key.into(), value))
                .collect(),
        )
    }

    /// `withoutEmpty`: an object of the fields that say something - a field with no value, or
    /// `null`, `""`, `[]` or `{}`, is no fact.
    pub fn without_empty<K: Into<String>>(fields: Vec<(K, Option<Data>)>) -> Self {
        Self::Object(
            fields
                .into_iter()
                .filter_map(|(key, value)| {
                    let value = value?;
                    (!value.is_empty()).then(|| (key.into(), value))
                })
                .collect(),
        )
    }

    /// Whether `withoutEmpty` leaves it out.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Null => true,
            Self::Text(text) => text.is_empty(),
            Self::List(items) => items.is_empty(),
            Self::Object(fields) => fields.is_empty(),
            Self::Bool(_) | Self::Number(_) => false,
        }
    }

    /// The field `key` of an object.
    pub fn get(&self, key: &str) -> Option<&Data> {
        match self {
            Self::Object(fields) => fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// The text it is, if it is one.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The object with `key` taken out.
    pub fn remove(&mut self, key: &str) {
        if let Self::Object(fields) = self {
            fields.retain(|(name, _)| name != key);
        }
    }

    /// The object with `fields` added after its own.
    pub fn extended(self, fields: Vec<(String, Data)>) -> Self {
        match self {
            Self::Object(mut own) => {
                own.extend(fields);
                Self::Object(own)
            }
            other => other,
        }
    }

    /// `JSON.stringify`: the text it is sent as.
    pub fn to_json_text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, false);
        out
    }

    /// `toStableJsonText`: the same, every object's keys in order, so two reads of the same
    /// facts give the same text whatever order their keys came in.
    pub fn to_stable_text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, true);
        out
    }

    fn write(&self, out: &mut String, sorted: bool) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Self::Number(value) => out.push_str(&js_number_text(*value)),
            Self::Text(text) => out.push_str(&quoted(text)),
            Self::List(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.write(out, sorted);
                }
                out.push(']');
            }
            Self::Object(fields) => {
                let mut order: Vec<&(String, Data)> = fields.iter().collect();
                if sorted {
                    // JavaScript's sort of keys: by UTF-16 code unit.
                    order.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
                }
                out.push('{');
                for (index, (key, value)) in order.into_iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&quoted(key));
                    out.push(':');
                    value.write(out, sorted);
                }
                out.push('}');
            }
        }
    }

    /// The value as it is stored.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(value) => Value::Bool(*value),
            Self::Number(value) => js_number_value(*value),
            Self::Text(text) => Value::String(text.clone()),
            Self::List(items) => Value::Array(items.iter().map(Self::to_value).collect()),
            Self::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| (key.clone(), value.to_value()))
                    .collect::<Map<String, Value>>(),
            ),
        }
    }
}

/// A text as `JSON.stringify` writes it.
fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// The largest whole number a double holds exactly, and past which JavaScript writes one with an
/// exponent.
const MAX_PLAIN_WHOLE: f64 = 1e21;

/// A number as JavaScript writes it: a whole one without a fraction, `null` for one that is no
/// number.
fn js_number_text(value: f64) -> String {
    if !value.is_finite() {
        return "null".to_string();
    }
    if value.fract() == 0.0 && value.abs() < MAX_PLAIN_WHOLE {
        // Whole, and within what is written plainly.
        #[allow(clippy::cast_possible_truncation)]
        let whole = value as i128;
        return whole.to_string();
    }
    value.to_string()
}

fn js_number_value(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.007_199_254_740_992e15 {
        #[allow(clippy::cast_possible_truncation)]
        return Value::Number(Number::from(value as i64));
    }
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_written_as_json_stringify_and_hashed_with_its_keys_in_order() {
        let data = Data::object(vec![
            ("id", Data::text("S1")),
            ("fact", Data::text("what the store \"holds\"\n")),
            ("records", Data::int(12_000)),
            ("share", Data::Number(0.5)),
            ("Zeta", Data::List(vec![Data::Bool(true), Data::Null])),
        ]);
        assert_eq!(
            data.to_json_text(),
            r#"{"id":"S1","fact":"what the store \"holds\"\n","records":12000,"share":0.5,"Zeta":[true,null]}"#
        );
        assert_eq!(
            data.to_stable_text(),
            r#"{"Zeta":[true,null],"fact":"what the store \"holds\"\n","id":"S1","records":12000,"share":0.5}"#
        );
        assert_eq!(data.to_value()["records"], serde_json::json!(12000));
    }

    #[test]
    fn without_empty_keeps_what_says_something() {
        let data = Data::without_empty(vec![
            ("a", Some(Data::text(""))),
            ("b", None),
            ("c", Some(Data::List(Vec::new()))),
            ("d", Some(Data::Object(Vec::new()))),
            ("e", Some(Data::Bool(false))),
            ("f", Some(Data::int(0))),
            ("g", Some(Data::Null)),
        ]);
        assert_eq!(data.to_json_text(), r#"{"e":false,"f":0}"#);
    }
}
