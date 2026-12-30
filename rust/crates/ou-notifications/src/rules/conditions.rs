//! The conditions of chat notification rules and scheduled summaries: how one compares a record's
//! value with its own.

use ou_db_pg::relation_id;
use ou_model_hooks::workspace_conditions::ConditionType;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// Whether JavaScript reads a JSON value as true: anything but `false`, `0`, `""` and
/// `null`.
pub(crate) fn is_js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// A text as Node's `Number(text)` reads it, `None` where that is `NaN`, so that the two
/// compare as numbers exactly where `doesConditionMatch` does: a blank text is 0,
/// `Infinity` is a number, and so are `0x`, `0o` and `0b` integers.
pub(crate) fn js_number(text: &str) -> Option<f64> {
    // JavaScript's white space and line ends: Unicode's, less U+0085 and with U+FEFF.
    let trimmed =
        text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
    if trimmed.is_empty() {
        return Some(0.0);
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = trimmed.strip_prefix(prefix) {
            if digits.is_empty() {
                return None;
            }
            return digits.chars().try_fold(0.0, |number: f64, digit| {
                digit
                    .to_digit(radix)
                    .map(|d| number * f64::from(radix) + f64::from(d))
            });
        }
    }
    let unsigned = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    if unsigned == "Infinity" {
        return Some(if trimmed.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    // Rust also reads `inf`, `infinity` and `NaN` in any case, which Node does not.
    if !unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return None;
    }
    trimmed.parse().ok()
}

/// A record's value or a condition's, as Node's `doesConditionMatch` takes it: one
/// text (a title, a severity's id) or a list of them (label ids). A value that is
/// missing is `None` where one is asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConditionValue {
    /// One text.
    Text(String),
    /// A list of texts.
    List(Vec<String>),
}

impl ConditionValue {
    /// What a condition's JSON compares with: one text, or a list of them, without blank ones. A
    /// number and a switch are the text they are written as, and an ID may be written as the API
    /// writes one. None for anything else.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let text = |value: &Value| match value {
            Value::String(text) => Some(text.clone()),
            Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
            _ => relation_id::read(value),
        };
        let Some(Value::Array(values)) = value else {
            return text(value?).map(Self::Text);
        };
        let texts = values.iter().filter_map(text);
        let texts = texts.map(|text| text.trim().to_owned());
        Some(Self::List(texts.filter(|text| !text.is_empty()).collect()))
    }

    /// An empty list, or an empty text.
    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Self::Text(text) => text.is_empty(),
            Self::List(list) => list.is_empty(),
        }
    }

    fn texts(&self) -> &[String] {
        match self {
            Self::Text(text) => std::slice::from_ref(text),
            Self::List(list) => list,
        }
    }
}

/// Whether a condition holds, as Node's `doesConditionMatch`
/// (`NotificationRuleConditionMatch.ts`) decides: nothing holds of a missing
/// value, nor against a missing condition value where the condition takes one;
/// two numbers compare as numbers
/// and anything else as text; a comparison must hold for every value against
/// every condition value (so it holds of no values at all); `Contains`,
/// `StartsWith` and `EndsWith` for some pair; `NotEqualTo` of two lists when
/// some value is not among the condition's, and otherwise when the two differ
/// (a list never equals a text); `IsEmpty` of an empty list or text; `True` and
/// `False` only of the text `true` or `false`; `ContainsAll` when each condition
/// value is in some value.
pub fn does_condition_value_match(
    value: Option<&ConditionValue>,
    condition: ConditionType,
    filter_value: Option<&ConditionValue>,
) -> bool {
    let nothing = ConditionValue::List(Vec::new());
    let filter_value = filter_value.or(condition.takes_no_value().then_some(&nothing));
    let (Some(value), Some(filter_value)) = (value, filter_value) else {
        return false;
    };
    let (values, filters) = (value.texts(), filter_value.texts());
    let compare =
        |a: &str, b: &str, by_num: fn(f64, f64) -> bool, by_text: fn(&str, &str) -> bool| match (
            js_number(a),
            js_number(b),
        ) {
            (Some(a), Some(b)) => by_num(a, b),
            _ => by_text(a, b),
        };
    let every_pair = |by_num: fn(f64, f64) -> bool, by_text: fn(&str, &str) -> bool| {
        values
            .iter()
            .all(|v| filters.iter().all(|f| compare(v, f, by_num, by_text)))
    };
    let some_pair =
        |test: fn(&str, &str) -> bool| values.iter().any(|v| filters.iter().any(|f| test(v, f)));
    match condition {
        ConditionType::EqualTo => every_pair(|a, b| a == b, |a, b| a == b),
        ConditionType::NotEqualTo => match (value, filter_value) {
            (ConditionValue::List(list), ConditionValue::List(of)) => {
                !list.iter().all(|v| of.contains(v))
            }
            (ConditionValue::Text(a), ConditionValue::Text(b)) => a != b,
            _ => true,
        },
        ConditionType::GreaterThan => every_pair(|a, b| a > b, |a, b| a > b),
        ConditionType::LessThan => every_pair(|a, b| a < b, |a, b| a < b),
        ConditionType::GreaterThanOrEqualTo => every_pair(|a, b| a >= b, |a, b| a >= b),
        ConditionType::LessThanOrEqualTo => every_pair(|a, b| a <= b, |a, b| a <= b),
        ConditionType::Contains | ConditionType::ContainsAny => some_pair(|v, f| v.contains(f)),
        ConditionType::NotContains => !some_pair(|v, f| v.contains(f)),
        ConditionType::StartsWith => some_pair(|v, f| v.starts_with(f)),
        ConditionType::EndsWith => some_pair(|v, f| v.ends_with(f)),
        ConditionType::IsEmpty => value.is_empty(),
        ConditionType::IsNotEmpty => !value.is_empty(),
        ConditionType::True => *value == ConditionValue::Text("true".to_owned()),
        ConditionType::False => *value == ConditionValue::Text("false".to_owned()),
        ConditionType::ContainsAll => filters
            .iter()
            .all(|f| values.iter().any(|v| v.contains(f.as_str()))),
    }
}

/// A condition of a chat notification rule or of a scheduled summary, as its JSON says it.
#[derive(Debug, Clone)]
pub struct Condition {
    check_on: String,
    /// None for a comparison there is not.
    how: Option<ConditionType>,
    value: Option<ConditionValue>,
}

impl Condition {
    /// The condition `json` says. None for one that does not say how it compares: it is passed
    /// over.
    pub fn read(json: &Value) -> Option<Self> {
        let text = |key: &str| json.get(key).and_then(Value::as_str).unwrap_or_default();
        let how = Some(text("conditionType")).filter(|how| !how.is_empty())?;
        Some(Self {
            check_on: text("checkOn").to_owned(),
            how: ConditionType::from_value(how),
            value: ConditionValue::read(json.get("value")),
        })
    }

    /// The name of the field it checks.
    pub fn check_on(&self) -> &str {
        &self.check_on
    }

    /// Whether it holds of a record with `values`, by the names of its fields. One on a field that
    /// the record does not have never holds, nor does one that compares in a way there is not.
    pub fn holds(&self, values: &HashMap<&str, ConditionValue>) -> bool {
        self.how.is_some_and(|how| {
            let value = values.get(self.check_on.as_str());
            does_condition_value_match(value, how, self.value.as_ref())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(value: &str) -> ConditionValue {
        ConditionValue::Text(value.to_owned())
    }

    #[test]
    fn a_condition_is_compared_with_what_its_json_says() {
        let list = |values: &[&str]| {
            ConditionValue::List(values.iter().map(|value| (*value).to_owned()).collect())
        };
        for (written, read) in [
            (json!("db"), Some(text("db"))),
            // As it is typed: a space in front of a word may be meant.
            (json!(" db"), Some(text(" db"))),
            (json!(500), Some(text("500"))),
            (json!(true), Some(text("true"))),
            (
                json!({ "_type": "ObjectID", "value": "a" }),
                Some(text("a")),
            ),
            (
                json!(["a", " b ", "", { "_id": "c" }, null, 7]),
                Some(list(&["a", "b", "c", "7"])),
            ),
            (json!([]), Some(list(&[]))),
            (json!({}), None),
            (Value::Null, None),
        ] {
            assert_eq!(ConditionValue::read(Some(&written)), read, "{written}");
        }
        assert_eq!(ConditionValue::read(None), None);
    }

    #[test]
    fn a_condition_holds_of_the_field_it_checks() {
        let values = HashMap::from([("Title", text("Checkout is down")), ("Notes", text(""))]);
        for (written, holds) in [
            (
                json!({ "checkOn": "Title", "conditionType": "Contains", "value": "down" }),
                Some(true),
            ),
            (
                json!({ "checkOn": "Title", "conditionType": "Contains", "value": "up" }),
                Some(false),
            ),
            // What compares with nothing needs no value.
            (
                json!({ "checkOn": "Notes", "conditionType": "Is Empty" }),
                Some(true),
            ),
            (
                json!({ "checkOn": "Title", "conditionType": "Is Empty", "value": null }),
                Some(false),
            ),
            (
                json!({ "checkOn": "Title", "conditionType": "Is Not Empty" }),
                Some(true),
            ),
            // A field the record does not have, and a comparison there is not.
            (
                json!({ "checkOn": "Owner", "conditionType": "Is Empty" }),
                Some(false),
            ),
            (
                json!({ "checkOn": "Title", "conditionType": "Has", "value": "down" }),
                Some(false),
            ),
            (json!({ "conditionType": "Is Empty" }), Some(false)),
            // One that does not say how it compares is no condition yet.
            (json!({ "checkOn": "Title", "value": "up" }), None),
            (json!({ "checkOn": "Title", "conditionType": "" }), None),
            (Value::Null, None),
        ] {
            let condition = Condition::read(&written);
            assert_eq!(
                condition.map(|condition| condition.holds(&values)),
                holds,
                "{written}"
            );
        }
    }
}
