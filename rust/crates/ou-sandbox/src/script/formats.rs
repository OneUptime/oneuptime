//! `Intl` and the methods that write for people: `ou-intl` does the work. Here a script's values
//! are handed to it, and its answers go back.

use super::doors::Given;
use crate::host::MemoryTracker;
use ou_config::js_json::{self, JsObject, JsValue};
use ou_intl::{ErrorKind, Formatter, Value};
use ou_js_engine::{Answer, Failure, Refusal, RefusalKind};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::Arc;

/// How many formatters a run keeps for calls that name the same again.
const FORMATTERS_KEPT: usize = 16;
/// The most that a formatter's locales and options take, in bytes of JSON, if it is kept.
const LARGEST_KEPT_BYTES: usize = 16 * 1024;

/// The formatters a script used last, the latest first.
#[derive(Debug, Default)]
pub(super) struct Formats {
    kept: VecDeque<Kept>,
}

#[derive(Debug)]
struct Kept {
    service: String,
    locales: String,
    options: String,
    formatter: Arc<Formatter>,
}

impl Formats {
    /// Answers the calls of the languages; none for any other.
    pub(super) fn answer(
        &mut self,
        name: &str,
        given: Given<'_>,
        memory: &MemoryTracker,
    ) -> Option<Result<Answer, Failure>> {
        let text = |answer: Result<String, ou_intl::Error>| {
            answer
                .map(|text| Answer::from(format!("t{text}")))
                .map_err(refused)
        };
        let value = |answer: Result<Value, ou_intl::Error>| {
            answer
                .map(|value| Answer::from(written(value)))
                .map_err(refused)
        };
        Some(match name {
            "intl" => self.format(given, memory),
            "order" => self.order(given),
            "upper case" => text(ou_intl::upper_case(&given.text(1), &read(&given.text(0)))),
            "lower case" => text(ou_intl::lower_case(&given.text(1), &read(&given.text(0)))),
            "intl values" => value(ou_intl::supported_values_of(&argument(&given.text(0)))),
            "locales" => {
                let locales = read(&given.text(1));
                value(match &*given.text(0) {
                    "" => ou_intl::canonical_locales(&locales),
                    service => {
                        ou_intl::supported_locales_of(service, &locales, &read(&given.text(2)))
                    }
                })
            }
            _ => return None,
        })
    }

    /// The formatter of a service (`NumberFormat`) or a method (`Number.prototype.toLocaleString`)
    /// for the locales and options in the given JSON.
    fn formatter(
        &mut self,
        service: &str,
        locales: &str,
        options: &str,
    ) -> Result<Arc<Formatter>, Failure> {
        let known = self.kept.iter().position(|kept| {
            kept.service == service && kept.locales == locales && kept.options == options
        });
        if let Some(kept) = known.and_then(|at| self.kept.remove(at)) {
            let formatter = Arc::clone(&kept.formatter);
            self.kept.push_front(kept);
            return Ok(formatter);
        }
        let (given_locales, given_options) = (read(locales), read(options));
        let made = Formatter::for_method(service, &given_locales, &given_options)
            .unwrap_or_else(|| Formatter::new(service, &given_locales, &given_options));
        let formatter = Arc::new(made.map_err(refused)?);
        if locales.len() + options.len() <= LARGEST_KEPT_BYTES {
            self.kept.truncate(FORMATTERS_KEPT - 1);
            self.kept.push_front(Kept {
                service: service.to_string(),
                locales: locales.to_string(),
                options: options.to_string(),
                formatter: Arc::clone(&formatter),
            });
        }
        Ok(formatter)
    }

    /// Makes a formatter, and calls the method named after its options, if any.
    fn format(&mut self, given: Given<'_>, memory: &MemoryTracker) -> Result<Answer, Failure> {
        let (service, method) = (given.text(0), given.text(3));
        let formatter = self.formatter(&service, &given.text(1), &given.text(2))?;
        let method = match &*method {
            "" if service.contains(".prototype.") => "format",
            "" => return Ok(Answer::from("u".to_string())),
            "segment" => return segments(&formatter, &given.text(4), memory),
            method => method,
        };
        let arguments: Vec<Value> = given.texts_from(4).map(|part| argument(&part)).collect();
        let answer = formatter.call(method, &arguments).map_err(refused)?;
        Ok(Answer::from(written(answer)))
    }

    fn order(&mut self, given: Given<'_>) -> Result<Answer, Failure> {
        let formatter = self.formatter(&given.text(0), &given.text(1), &given.text(2))?;
        let order = formatter.compare(&given.text(3), &given.text(4));
        Ok(Answer::Number(order.unwrap_or_default()))
    }
}

/// Where the pieces of a text begin and end, and whether each is a word if that was asked.
fn segments(formatter: &Formatter, text: &str, memory: &MemoryTracker) -> Result<Answer, Failure> {
    let text = text.strip_prefix('t').unwrap_or(text);
    let mut list = String::from("j[");
    let mut checked = 0;
    for piece in formatter.segments(text).into_iter().flatten() {
        if list.len() > 2 {
            list.push(',');
        }
        let end = piece.index + piece.text.encode_utf16().count();
        // Writing to a text cannot fail.
        let _ = match piece.is_word_like {
            Some(is_word) => write!(list, "[{},{end},{is_word}]", piece.index),
            None => write!(list, "[{},{end}]", piece.index),
        };
        if list.len() > checked {
            checked = (2 * list.len()).max(64 * 1024);
            memory.ensure_room(checked)?;
        }
    }
    list.push(']');
    Ok(Answer::from(list))
}

fn refused(error: ou_intl::Error) -> Failure {
    let kind = match error.kind {
        ErrorKind::Error => RefusalKind::Error,
        ErrorKind::Range => RefusalKind::Range,
        ErrorKind::Type => RefusalKind::Type,
    };
    Refusal::of(kind, error.message).into()
}

/// Maximum JSON byte length accepted for `Intl` locales/options payloads.
const MAX_INTL_JSON_BYTES: usize = 256 * 1024;

/// Locales or options in JSON; nothing stands for `undefined`.
fn read(json: &str) -> Value {
    if json.is_empty() || json.len() > MAX_INTL_JSON_BYTES {
        return Value::Undefined;
    }
    js_json::parse(json).map_or(Value::Undefined, plain)
}

fn plain(value: JsValue) -> Value {
    match value {
        JsValue::Null => Value::Null,
        JsValue::Bool(value) => Value::Bool(value),
        JsValue::Number(value) => Value::Number(value),
        JsValue::String(value) => Value::Text(value),
        JsValue::Array(items) => Value::List(items.into_iter().map(plain).collect()),
        JsValue::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(name, value)| (name, plain(value)))
                .collect(),
        ),
    }
}

/// An argument: a letter for its kind, then itself.
fn argument(part: &str) -> Value {
    let mut letters = part.chars();
    let kind = letters.next();
    let value = letters.as_str();
    match kind {
        Some('n') => Value::Number(value.parse().unwrap_or(f64::NAN)),
        Some('b') => Value::BigInt(value.to_string()),
        Some('t') => Value::Text(value.to_string()),
        Some('j') => read(value),
        _ => Value::Undefined,
    }
}

/// An answer, written as the arguments are.
fn written(value: Value) -> String {
    match value {
        Value::Undefined => "u".to_string(),
        Value::Text(text) => format!("t{text}"),
        value => format!("j{}", js_json::stringify(&in_json(value))),
    }
}

fn in_json(value: Value) -> JsValue {
    match value {
        Value::Undefined | Value::Null => JsValue::Null,
        Value::Bool(value) => JsValue::Bool(value),
        Value::Number(value) => JsValue::Number(value),
        Value::BigInt(text) | Value::Text(text) => JsValue::String(text),
        Value::List(items) => JsValue::Array(items.into_iter().map(in_json).collect()),
        Value::Object(entries) => entries
            .into_iter()
            .filter(|(_, value)| *value != Value::Undefined)
            .map(|(name, value)| (name, in_json(value)))
            .collect::<JsObject>()
            .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_come_and_go_as_they_are() {
        for (part, value) in [
            ("u", Value::Undefined),
            ("n-0", Value::Number(-0.0)),
            ("n1e+21", Value::Number(1e21)),
            ("nInfinity", Value::Number(f64::INFINITY)),
            ("b-12", Value::BigInt("-12".to_string())),
            ("tjust text", Value::Text("just text".to_string())),
            ("j[true]", Value::List(vec![Value::Bool(true)])),
        ] {
            assert_eq!(argument(part), value, "{part}");
        }
        assert!(matches!(argument("nNaN"), Value::Number(number) if number.is_nan()));
        let parts = Value::Object(vec![
            ("value".to_string(), Value::Text("1".to_string())),
            ("source".to_string(), Value::Undefined),
            ("at".to_string(), Value::Number(1.0)),
        ]);
        assert_eq!(written(parts), r#"j{"value":"1","at":1}"#);
        assert_eq!(written(Value::Text("a".to_string())), "ta");
    }
}
