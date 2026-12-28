//! What goes in and out of [`Formatter`](crate::Formatter): a script's values, and the errors a
//! script catches.

use std::fmt;

/// A value of JavaScript, as far as `Intl` reads and answers it.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Value {
    /// `undefined`
    #[default]
    Undefined,
    /// `null`
    Null,
    /// `true` or `false`
    Bool(bool),
    /// A number.
    Number(f64),
    /// A BigInt, by its decimal digits ("-12").
    BigInt(String),
    /// A string.
    Text(String),
    /// An array.
    List(Vec<Value>),
    /// An object, by the names of its properties, in their order.
    Object(Vec<(String, Value)>),
}

impl Value {
    /// The property `name`, `undefined` where there is none.
    pub fn get(&self, name: &str) -> &Value {
        match self {
            Value::Object(entries) => entries
                .iter()
                .find(|(key, _)| key == name)
                .map_or(&Value::Undefined, |(_, value)| value),
            _ => &Value::Undefined,
        }
    }

    pub(crate) fn text(text: impl Into<String>) -> Value {
        Value::Text(text.into())
    }

    /// An object with these properties.
    pub(crate) fn object(entries: Vec<(&str, Value)>) -> Value {
        Value::Object(
            entries
                .into_iter()
                .map(|(name, value)| (name.to_string(), value))
                .collect(),
        )
    }

    pub(crate) fn is_object(&self) -> bool {
        matches!(self, Value::Object(_) | Value::List(_))
    }

    /// The value with its type in front, as V8 names it in an error: "number 5".
    pub(crate) fn with_kind(&self) -> String {
        let kind = match self {
            Value::Bool(_) => "boolean ",
            Value::Number(_) => "number ",
            Value::BigInt(_) => "bigint ",
            Value::Object(_) => "object ",
            _ => "",
        };
        format!("{kind}{}", self.to_text())
    }

    /// `String(value)`
    pub fn to_text(&self) -> String {
        match self {
            Value::Undefined => "undefined".to_string(),
            Value::Null => "null".to_string(),
            Value::Bool(value) => value.to_string(),
            Value::Number(number) => number_text(*number),
            Value::BigInt(digits) => digits.clone(),
            Value::Text(text) => text.clone(),
            Value::List(items) => items
                .iter()
                .map(|item| match item {
                    Value::Undefined | Value::Null => String::new(),
                    item => item.to_text(),
                })
                .collect::<Vec<_>>()
                .join(","),
            Value::Object(_) => "[object Object]".to_string(),
        }
    }

    /// `Number(value)`
    pub(crate) fn to_number(&self) -> f64 {
        match self {
            Value::Undefined | Value::Object(_) => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(value) => f64::from(u8::from(*value)),
            Value::Number(number) => *number,
            Value::List(_) => text_number(&self.to_text()),
            Value::BigInt(text) | Value::Text(text) => text_number(text),
        }
    }

    /// `Boolean(value)`
    pub(crate) fn to_bool(&self) -> bool {
        match self {
            Value::Undefined | Value::Null => false,
            Value::Bool(value) => *value,
            Value::Number(number) => *number != 0.0 && !number.is_nan(),
            Value::BigInt(digits) => digits != "0",
            Value::Text(text) => !text.is_empty(),
            Value::List(_) | Value::Object(_) => true,
        }
    }
}

fn number_text(number: f64) -> String {
    if number.is_nan() {
        "NaN".to_string()
    } else if number.is_infinite() {
        if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_string()
    } else if number == 0.0 {
        "0".to_string()
    } else {
        number.to_string()
    }
}

fn text_number(text: &str) -> f64 {
    let text = text.trim();
    let digits = |radix| {
        let digits = text.get(2..).filter(|digits| !digits.is_empty())?;
        digits.chars().try_fold(0.0, |number, letter| {
            Some(number * f64::from(radix) + f64::from(letter.to_digit(radix)?))
        })
    };
    let radix = match text.get(..2) {
        Some("0x" | "0X") => Some(16),
        Some("0o" | "0O") => Some(8),
        Some("0b" | "0B") => Some(2),
        _ => None,
    };
    if let Some(radix) = radix {
        return digits(radix).unwrap_or(f64::NAN);
    }
    match text {
        "" => 0.0,
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        // Rust reads "inf" and "nan" too, which JavaScript does not.
        text if text.contains(['n', 'N', 'i', 'I']) => f64::NAN,
        text => text.parse().unwrap_or(f64::NAN),
    }
}

/// The class of an error a script catches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// `Error`
    Error,
    /// `RangeError`
    Range,
    /// `TypeError`
    Type,
}

/// What `Intl` throws, in the words of V8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    /// Its class.
    pub kind: ErrorKind,
    /// Its message.
    pub message: String,
}

impl Error {
    pub(crate) fn new(message: impl Into<String>) -> Error {
        Error {
            kind: ErrorKind::Error,
            message: message.into(),
        }
    }

    pub(crate) fn range(message: impl Into<String>) -> Error {
        Error {
            kind: ErrorKind::Range,
            message: message.into(),
        }
    }

    pub(crate) fn type_error(message: impl Into<String>) -> Error {
        Error {
            kind: ErrorKind::Type,
            message: message.into(),
        }
    }

    /// The name of its class: "RangeError".
    pub fn name(&self) -> &'static str {
        match self.kind {
            ErrorKind::Error => "Error",
            ErrorKind::Range => "RangeError",
            ErrorKind::Type => "TypeError",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name(), self.message)
    }
}

impl std::error::Error for Error {}

/// A piece of what a formatter writes, as `formatToParts` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    /// "month", "literal", ...
    pub(crate) kind: &'static str,
    pub(crate) value: String,
}

impl Part {
    pub(crate) fn new(kind: &'static str, value: impl Into<String>) -> Part {
        Part {
            kind,
            value: value.into(),
        }
    }

    pub(crate) fn literal(value: impl Into<String>) -> Part {
        Part::new("literal", value)
    }
}

/// The text the parts make up.
pub(crate) fn text_of(parts: &[Part]) -> String {
    parts.iter().map(|part| part.value.as_str()).collect()
}

/// Neighbours of the kind `literal` as one part, and none that is empty.
pub(crate) fn joined(parts: Vec<Part>) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::with_capacity(parts.len());
    for part in parts {
        if part.value.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.kind == "literal" && part.kind == "literal" => {
                last.value.push_str(&part.value);
            }
            _ => out.push(part),
        }
    }
    out
}

/// The array `formatToParts` answers.
pub(crate) fn parts_value(parts: &[Part]) -> Value {
    Value::List(
        parts
            .iter()
            .map(|part| {
                Value::object(vec![
                    ("type", Value::text(part.kind)),
                    ("value", Value::text(&part.value)),
                ])
            })
            .collect(),
    )
}

/// Which end of a range a part is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Start,
    End,
    Shared,
}

/// The array `formatRangeToParts` answers.
pub(crate) fn range_value(parts: Vec<(Part, Source)>) -> Value {
    Value::List(
        parts
            .into_iter()
            .map(|(part, source)| {
                let source = match source {
                    Source::Start => "startRange",
                    Source::End => "endRange",
                    Source::Shared => "shared",
                };
                Value::object(vec![
                    ("type", Value::text(part.kind)),
                    ("value", Value::text(part.value)),
                    ("source", Value::text(source)),
                ])
            })
            .collect(),
    )
}
