//! How If / Else and Switch / Case compare a value with another: Node's
//! `ConditionEvaluation.ts`, and how Switch / Case reads its cases
//! (`SwitchCases.ts` and the `Switch` step).
//!
//! The comparisons follow JavaScript's own (`==`, `<`, `Number()`,
//! `String()`), because a workflow must take the same branch here as it did
//! in Node.

use std::collections::BTreeSet;

use serde_json::{json, Map, Value};

use crate::builder::switch_cases::{switch_case_condition, switch_case_label};
use crate::components::ComponentRunOutcome;
use crate::js;
use crate::step_log::StepLog;
use crate::types::WorkflowError;

/// A comparison that needs a value to compare with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Comparison {
    EqualTo,
    NotEqualTo,
    StrictEqualTo,
    StrictNotEqualTo,
    GreaterThan,
    GreaterThanOrEqualTo,
    LessThan,
    LessThanOrEqualTo,
    Contains,
    DoesNotContain,
    StartsWith,
    EndsWith,
}

/// A comparison a step can store: `ConditionOperator`, and the strict two
/// that workflows written as JavaScript hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operator {
    IsEmpty,
    IsNotEmpty,
    Compare(Comparison),
}

const OPERATORS: [(&str, Operator); 14] = [
    ("==", Operator::Compare(Comparison::EqualTo)),
    ("!=", Operator::Compare(Comparison::NotEqualTo)),
    (">", Operator::Compare(Comparison::GreaterThan)),
    (">=", Operator::Compare(Comparison::GreaterThanOrEqualTo)),
    ("<", Operator::Compare(Comparison::LessThan)),
    ("<=", Operator::Compare(Comparison::LessThanOrEqualTo)),
    ("contains", Operator::Compare(Comparison::Contains)),
    (
        "does not contain",
        Operator::Compare(Comparison::DoesNotContain),
    ),
    ("starts with", Operator::Compare(Comparison::StartsWith)),
    ("ends with", Operator::Compare(Comparison::EndsWith)),
    ("is empty", Operator::IsEmpty),
    ("is not empty", Operator::IsNotEmpty),
    ("===", Operator::Compare(Comparison::StrictEqualTo)),
    ("!==", Operator::Compare(Comparison::StrictNotEqualTo)),
];

/// `normalizeConditionOperatorText`: trimmed, each run of white space one
/// space, lower case.
fn normalize_operator_text(raw: &str) -> String {
    raw.split(js::is_js_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// `resolveConditionOperator`. Nothing stored (a falsy value, or blank text)
/// is `==`. Anything else must name a comparison; when it does not, the
/// error holds the stored value as `String()` writes it.
pub(crate) fn resolve_operator(raw: Option<&Value>) -> Result<Operator, String> {
    let Some(raw) = raw.filter(js::is_truthy) else {
        return Ok(Operator::Compare(Comparison::EqualTo));
    };
    let text = js::value_to_string(raw);
    let normalized = normalize_operator_text(&text);
    if normalized.is_empty() {
        return Ok(Operator::Compare(Comparison::EqualTo));
    }
    OPERATORS
        .iter()
        .find(|(name, _)| *name == normalized)
        .map(|(_, operator)| *operator)
        .ok_or(text)
}

/// `ConditionValueType`: how a value is compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValueType {
    Text,
    Boolean,
    Number,
    Null,
    Undefined,
}

impl ValueType {
    /// `getConditionValueType`: only the exact names count; anything else is
    /// text.
    pub(crate) fn parse(raw: Option<&Value>) -> Self {
        match raw.and_then(Value::as_str) {
            Some("boolean") => Self::Boolean,
            Some("number") => Self::Number,
            Some("null") => Self::Null,
            Some("undefined") => Self::Undefined,
            _ => Self::Text,
        }
    }

    fn priority(self) -> u8 {
        match self {
            Self::Boolean => 2,
            Self::Number => 1,
            Self::Text | Self::Null | Self::Undefined => 0,
        }
    }

    fn is_nullish(self) -> bool {
        matches!(self, Self::Null | Self::Undefined)
    }
}

/// `getEffectiveConditionTypes`: two different types meet at the more
/// specific one, unless either is null or undefined.
pub(crate) fn effective_types(first: ValueType, second: ValueType) -> (ValueType, ValueType) {
    if first == second || first.is_nullish() || second.is_nullish() {
        return (first, second);
    }
    let common = if first.priority() >= second.priority() {
        first
    } else {
        second
    };
    (common, common)
}

/// A JavaScript primitive. The derived equality is JavaScript's `===`.
#[derive(Debug, Clone, PartialEq)]
enum Primitive {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
}

impl Primitive {
    /// `String(value)`.
    fn text(&self) -> String {
        match self {
            Self::Undefined => "undefined".to_string(),
            Self::Null => "null".to_string(),
            Self::Bool(value) => value.to_string(),
            Self::Number(value) => js::number_to_string(*value),
            Self::Text(value) => value.clone(),
        }
    }

    /// `Number(value)`, undefined as NaN.
    fn number(&self) -> f64 {
        match self {
            Self::Undefined => f64::NAN,
            Self::Null => 0.0,
            Self::Bool(value) => f64::from(u8::from(*value)),
            Self::Number(value) => *value,
            Self::Text(value) => js::string_to_number(value),
        }
    }
}

/// `conditionTextOf`: objects, lists and null as JSON, nothing as "".
fn condition_text(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(value @ (Value::Null | Value::Array(_) | Value::Object(_))) => {
            js::json_stringify(value)
        }
        Some(value) => js::value_to_string(value),
    }
}

/// `toConditionValue`.
fn to_condition_value(value: Option<&Value>, value_type: ValueType) -> Primitive {
    let text = condition_text(value);
    match value_type {
        ValueType::Boolean => Primitive::Bool(text == "true"),
        ValueType::Number => {
            let number = js::string_to_number(&text);
            // NaN and -0 both read as 0.
            Primitive::Number(if number.is_nan() || number == 0.0 {
                0.0
            } else {
                number
            })
        }
        ValueType::Null => Primitive::Null,
        ValueType::Undefined => Primitive::Undefined,
        ValueType::Text => Primitive::Text(text),
    }
}

/// JavaScript's `==` between the two sides of a condition. Null and
/// undefined equal each other and nothing else. Two sides that are neither
/// always have the same type ([`effective_types`] gives both the same one),
/// and between values of one type `==` is `===`; so Node's conversions for
/// a boolean or text against a number never run and are not written here.
fn loosely_equals(left: &Primitive, right: &Primitive) -> bool {
    use Primitive::{Null, Undefined};
    match (left, right) {
        (Undefined | Null, Undefined | Null) => true,
        (Undefined | Null, _) | (_, Undefined | Null) => false,
        _ => left == right,
    }
}

/// JavaScript's `left < right`: text with text in UTF-16 order, anything
/// else as numbers. None stands for a comparison with NaN, which makes every
/// relational operator false.
fn less_than(left: &Primitive, right: &Primitive) -> Option<bool> {
    if let (Primitive::Text(left), Primitive::Text(right)) = (left, right) {
        return Some(left.encode_utf16().lt(right.encode_utf16()));
    }
    let (left, right) = (left.number(), right.number());
    if left.is_nan() || right.is_nan() {
        return None;
    }
    Some(left < right)
}

/// A whole `{{local...}}` or `{{global...}}` reference left in the text: one
/// that found nothing.
fn is_unresolved_reference(text: &str) -> bool {
    let Some(inner) = text
        .strip_prefix("{{")
        .and_then(|rest| rest.strip_suffix("}}"))
    else {
        return false;
    };
    let inner = inner.trim_start_matches(js::is_js_whitespace);
    (inner.starts_with("local.") || inner.starts_with("global.")) && !inner.contains(['{', '}'])
}

/// `isEmptyConditionValue`.
fn is_empty_condition_value(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => {
            let text = js::js_trim(text);
            if text.is_empty() || is_unresolved_reference(text) {
                return true;
            }
            if !text.starts_with(['[', '{']) {
                return false;
            }
            match serde_json::from_str::<Value>(text) {
                Ok(Value::Array(items)) => items.is_empty(),
                Ok(Value::Object(map)) => map.is_empty(),
                _ => false,
            }
        }
        Some(Value::Array(items)) => items.is_empty(),
        Some(Value::Object(map)) => map.is_empty(),
        Some(Value::Bool(_) | Value::Number(_)) => false,
    }
}

/// The two sides of a comparison and how each is compared.
#[derive(Debug, Clone, Copy)]
struct ConditionInputs<'a> {
    value_to_check: Option<&'a Value>,
    compare_with: Option<&'a Value>,
    value_to_check_type: Option<&'a Value>,
    compare_with_type: Option<&'a Value>,
}

fn evaluate_resolved(operator: Operator, inputs: ConditionInputs<'_>) -> bool {
    let comparison = match operator {
        Operator::IsEmpty => return is_empty_condition_value(inputs.value_to_check),
        Operator::IsNotEmpty => return !is_empty_condition_value(inputs.value_to_check),
        Operator::Compare(comparison) => comparison,
    };
    let (left_type, right_type) = effective_types(
        ValueType::parse(inputs.value_to_check_type),
        ValueType::parse(inputs.compare_with_type),
    );
    let left = to_condition_value(inputs.value_to_check, left_type);
    let right = to_condition_value(inputs.compare_with, right_type);
    match comparison {
        Comparison::EqualTo => loosely_equals(&left, &right),
        Comparison::NotEqualTo => !loosely_equals(&left, &right),
        Comparison::StrictEqualTo => left == right,
        Comparison::StrictNotEqualTo => left != right,
        Comparison::GreaterThan => less_than(&right, &left) == Some(true),
        Comparison::LessThan => less_than(&left, &right) == Some(true),
        Comparison::GreaterThanOrEqualTo => less_than(&left, &right) == Some(false),
        Comparison::LessThanOrEqualTo => less_than(&right, &left) == Some(false),
        Comparison::Contains => left.text().contains(&right.text()),
        Comparison::DoesNotContain => !left.text().contains(&right.text()),
        Comparison::StartsWith => left.text().starts_with(&right.text()),
        Comparison::EndsWith => left.text().ends_with(&right.text()),
    }
}

/// Compares two values as an If / Else step does (Node's
/// `evaluateCondition`): `value_to_check <operator> compare_with`, each side
/// read as its stored type. Fails when the operator names no comparison.
pub fn evaluate_condition(
    value_to_check: Option<&Value>,
    operator: Option<&Value>,
    compare_with: Option<&Value>,
    value_to_check_type: Option<&Value>,
    compare_with_type: Option<&Value>,
) -> Result<bool, WorkflowError> {
    let operator = resolve_operator(operator).map_err(|text| {
        WorkflowError::BadData(format!(
            "If / Else cannot compare with \"{text}\". Open the step and choose a comparison, such as is equal to."
        ))
    })?;
    Ok(evaluate_resolved(
        operator,
        ConditionInputs {
            value_to_check,
            compare_with,
            value_to_check_type,
            compare_with_type,
        },
    ))
}

/// The If / Else step: Yes when the condition is met, No when not. A
/// condition it cannot check fails the run, with what went wrong in the log.
pub(crate) fn run_if_else(
    args: &Map<String, Value>,
    logs: &mut StepLog,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let met = evaluate_condition(
        args.get("input-1"),
        args.get("operator"),
        args.get("input-2"),
        args.get("input-1-type"),
        args.get("input-2-type"),
    )
    .inspect_err(|err| {
        logs.push("Could not check the condition.".to_string());
        logs.push(err.to_string());
    })?;
    Ok(ComponentRunOutcome::ok(
        if met { "yes" } else { "no" },
        json!({}),
    ))
}

// ----------------------------------------------------------------------------
// Switch / Case
// ----------------------------------------------------------------------------

/// The output taken when no case matches, and the input. Neither can be a
/// case's id.
const RESERVED_CASE_IDS: [&str; 2] = ["default", "in"];

/// How much of a comparison an error message quotes.
pub(crate) const SENTENCE_VALUE_MAX_LENGTH: usize = 60;

/// One case as `parseSwitchCases` reads it: each field as text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SwitchCase {
    pub(crate) id: String,
    pub(crate) comparison: String,
    pub(crate) value: String,
    pub(crate) compare_as: String,
}

/// `textOf`: nothing as "", objects and lists as JSON, anything else as
/// `String()` writes it.
fn case_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(value @ (Value::Array(_) | Value::Object(_))) => js::json_stringify(value),
        Some(value) => js::value_to_string(value),
    }
}

/// An id a connection can hold: 1 to 64 letters, digits, `_` or `-`.
fn is_case_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `parseSwitchCases`. Nothing, or blank text, is no cases; text is read as
/// JSON; None when the cases are not a list. Items that are not objects are
/// left out. A case without a usable id (missing, malformed, reserved or
/// taken by an earlier case) gets the first free `case-N`.
pub(crate) fn parse_switch_cases(raw: Option<&Value>) -> Option<Vec<SwitchCase>> {
    let parsed;
    let list = match raw {
        None | Some(Value::Null) => return Some(Vec::new()),
        Some(Value::String(text)) if js::js_trim(text).is_empty() => return Some(Vec::new()),
        Some(Value::String(text)) => {
            parsed = serde_json::from_str::<Value>(text).ok()?;
            &parsed
        }
        Some(other) => other,
    };
    let objects: Vec<&Map<String, Value>> = list
        .as_array()?
        .iter()
        .filter_map(Value::as_object)
        .collect();

    let mut taken = BTreeSet::new();
    let mut kept_ids = Vec::with_capacity(objects.len());
    for item in &objects {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| is_case_id(id) && !RESERVED_CASE_IDS.contains(id) && !taken.contains(*id));
        if let Some(id) = id {
            taken.insert(id.to_string());
        }
        kept_ids.push(id.map(str::to_string));
    }

    let mut next = 1usize;
    let mut cases = Vec::with_capacity(objects.len());
    for (item, kept) in objects.into_iter().zip(kept_ids) {
        let id = match kept {
            Some(id) => id,
            None => {
                while taken.contains(&format!("case-{next}")) {
                    next += 1;
                }
                let id = format!("case-{next}");
                taken.insert(id.clone());
                id
            }
        };
        cases.push(SwitchCase {
            id,
            comparison: case_text(item.get("comparison")),
            value: case_text(item.get("value")),
            compare_as: case_text(item.get("compareAs")),
        });
    }
    Some(cases)
}

/// Cuts text longer than `max` UTF-16 units to `max - 1` characters and an
/// ellipsis, never splitting a character (`shorten` in `SwitchCases.ts`).
pub(crate) fn shorten(text: &str, max: usize) -> String {
    if js::utf16_len(text) <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", head.trim_end_matches(js::is_js_whitespace))
}

/// "Case 1", "Cases 1 and 2", "Cases 1 to 4".
fn list_case_numbers(count: usize) -> String {
    match count {
        1 => "Case 1".to_string(),
        2 => "Cases 1 and 2".to_string(),
        _ => format!("Cases 1 to {count}"),
    }
}

/// The cases to name things after (`getNamingCases`): as they are `configured`, not as this run
/// filled them in, which can be with a secret variable. A case the settings do not have, as when
/// a reference names the whole list, is named by its number alone.
fn naming_cases(cases: &[SwitchCase], configured: Option<&Map<String, Value>>) -> Vec<SwitchCase> {
    let Some(configured) = configured else {
        return cases.to_vec();
    };
    let configured = parse_switch_cases(configured.get("cases")).unwrap_or_default();
    let named = cases.iter().enumerate().map(|(index, case)| {
        let as_configured = configured.get(index).filter(|named| named.id == case.id);
        as_configured.cloned().unwrap_or_else(|| SwitchCase {
            id: case.id.clone(),
            ..SwitchCase::default()
        })
    });
    named.collect()
}

/// The Switch / Case step: the first case whose comparison holds for the
/// value to check (argument `value`) is taken; Default when none does. Its
/// log and its reason name the cases as they are `configured`.
///
/// Every case's comparison is checked before any case is compared, so a
/// broken case stops every run, not only the ones whose value reaches it.
pub(crate) fn run_switch(
    args: &Map<String, Value>,
    configured: Option<&Map<String, Value>>,
    logs: &mut StepLog,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let Some(cases) = parse_switch_cases(args.get("cases")) else {
        logs.push("Could not read the cases.".to_string());
        return Err(WorkflowError::BadData(
            "The cases of this Switch / Case could not be read: they are not a list. Open the step and save its cases again."
                .to_string(),
        ));
    };

    let named = naming_cases(&cases, configured);
    let mut operators = Vec::with_capacity(cases.len());
    for (index, (case, named)) in cases.iter().zip(&named).enumerate() {
        let comparison = Value::String(case.comparison.clone());
        let Ok(operator) = resolve_operator(Some(&comparison)) else {
            let message = format!(
                "Switch / Case cannot compare case {} with \"{}\". Open the step and choose a comparison for it, such as is equal to.",
                index + 1,
                shorten(&named.comparison, SENTENCE_VALUE_MAX_LENGTH)
            );
            logs.push("Could not check the cases.".to_string());
            logs.push(message.clone());
            return Err(WorkflowError::BadData(message));
        };
        operators.push(operator);
    }

    let value_to_check = args.get("value");
    for (index, ((case, operator), named)) in cases.iter().zip(operators).zip(&named).enumerate() {
        let value = Value::String(case.value.clone());
        let compare_as = Value::String(case.compare_as.clone());
        let matched = evaluate_resolved(
            operator,
            ConditionInputs {
                value_to_check,
                compare_with: Some(&value),
                value_to_check_type: Some(&compare_as),
                compare_with_type: Some(&compare_as),
            },
        );
        let number = index + 1;
        let label = switch_case_label(named, index);
        if !matched {
            logs.push(format!("Case {number} ({label}): no match."));
            continue;
        }
        logs.push(format!("Case {number} ({label}): matched."));
        let mut reason = match switch_case_condition(named) {
            Some(condition) => format!("Case {number} matched: the value {condition}."),
            None => format!("Case {number} matched."),
        };
        if index > 0 {
            reason = format!("{reason} {} did not.", list_case_numbers(index));
        }
        logs.push(reason.clone());
        return Ok(ComponentRunOutcome {
            return_values: json!({}).into(),
            execute_port: case.id.clone(),
            execute_port_reason: Some(reason),
            suspend_for_ms: None,
            reenter_current_component_on_resume: false,
        });
    }

    let reason = match cases.len() {
        0 => "This step has no cases, so it took Default.".to_string(),
        1 => "The one case did not match, so the step took Default.".to_string(),
        count => format!("None of the {count} cases matched, so the step took Default."),
    };
    logs.push(reason.clone());
    Ok(ComponentRunOutcome {
        return_values: json!({}).into(),
        execute_port: "default".to_string(),
        execute_port_reason: Some(reason),
        suspend_for_ms: None,
        reenter_current_component_on_resume: false,
    })
}

#[cfg(test)]
mod tests {
    //! The cases are Node's (`ConditionEvaluation.test.ts`), plus the ones
    //! this port used to get wrong.

    use super::*;

    /// If / Else's comparison on a step's arguments; a missing key is
    /// undefined.
    fn condition(args: &Value) -> Result<bool, String> {
        let get = |key: &str| args.get(key);
        evaluate_condition(
            get("input-1"),
            get("operator"),
            get("input-2"),
            get("input-1-type"),
            get("input-2-type"),
        )
        .map_err(|err| err.to_string())
    }

    fn check_all(cases: &[(&'static str, Value, bool)]) {
        let actual: Vec<_> = cases
            .iter()
            .map(|(name, args, _)| (*name, condition(args)))
            .collect();
        let expected: Vec<_> = cases
            .iter()
            .map(|(name, _, met)| (*name, Ok(*met)))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn text_compares_as_javascript_compares_strings() {
        check_all(&[
            (
                "capitals count",
                json!({ "input-1": "Error", "operator": "==", "input-2": "error" }),
                false,
            ),
            (
                "quotes are text",
                json!({ "input-1": "said \"ready\".", "operator": "==", "input-2": "said \"ready\"." }),
                true,
            ),
            (
                "a backslash is not an escape",
                json!({ "input-1": "C:\\temp\\file", "operator": "contains", "input-2": "\t" }),
                false,
            ),
            (
                "as text, 10 comes before 9",
                json!({ "input-1": "10", "operator": ">", "input-2": "9" }),
                false,
            ),
            (
                "as text, dates order",
                json!({ "input-1": "2026-10-01", "operator": ">", "input-2": "2026-09-30" }),
                true,
            ),
            (
                "as text, later dates are not less",
                json!({ "input-1": "2026-10-01", "operator": "<=", "input-2": "2026-09-30" }),
                false,
            ),
            (
                "text is ordered by UTF-16 units",
                json!({ "input-1": "\u{FF5E}", "operator": "<", "input-2": "\u{1F600}" }),
                false,
            ),
            (
                "contains",
                json!({ "input-1": "Sev 1: database down", "operator": "contains", "input-2": "Sev 1" }),
                true,
            ),
            (
                "does not contain",
                json!({ "input-1": "all good", "operator": "does not contain", "input-2": "error" }),
                true,
            ),
            (
                "starts with",
                json!({ "input-1": "prod-eu-1", "operator": "starts with", "input-2": "prod" }),
                true,
            ),
            (
                "ends with",
                json!({ "input-1": "prod-eu-1", "operator": "ends with", "input-2": "-2" }),
                false,
            ),
            (
                "null reads as the text null",
                json!({ "input-1": null, "operator": "==", "input-2": "null" }),
                true,
            ),
            (
                "nothing reads as empty text",
                json!({ "operator": "==", "input-2": "" }),
                true,
            ),
            (
                "numbers read as JavaScript writes them",
                json!({ "input-1": 5.0, "operator": "==", "input-2": "5" }),
                true,
            ),
            (
                "objects read as JSON",
                json!({ "input-1": { "a": 1 }, "operator": "contains", "input-2": "\"a\":1" }),
                true,
            ),
            (
                "not equal",
                json!({ "input-1": "a", "operator": "!=", "input-2": "b" }),
                true,
            ),
        ]);
    }

    #[test]
    fn numbers_compare_as_numbers_read_with_number() {
        let number = |a: Value, op: &str, b: Value| json!({ "input-1": a, "operator": op, "input-2": b, "input-1-type": "number", "input-2-type": "number" });
        check_all(&[
            (
                "10 is greater than 9",
                number(json!("10"), ">", json!("9")),
                true,
            ),
            (
                "200 is 200.0",
                number(json!(200), "==", json!("200.0")),
                true,
            ),
            (
                "spaces do not matter",
                number(json!(" 12 "), "==", json!("12")),
                true,
            ),
            (
                "not a number is 0",
                number(json!("abc"), "==", json!("0")),
                true,
            ),
            (
                "hexadecimal",
                number(json!("0x10"), "==", json!("16")),
                true,
            ),
            ("exponent", number(json!("1e3"), ">=", json!(1000)), true),
            (
                "Infinity",
                number(json!("Infinity"), ">", json!(1e308)),
                true,
            ),
            (
                "400 is at most 400",
                number(json!("400"), "<=", json!(400)),
                true,
            ),
            ("-0 is 0", number(json!("-0"), "===", json!(0)), true),
            ("less than", number(json!("-5"), "<", json!("-4.5")), true),
            (
                "contains reads the number",
                number(json!("1e3"), "contains", json!("100")),
                true,
            ),
            (
                "one side typed as a number makes both numbers",
                json!({ "input-1": "10", "operator": ">", "input-2": "9", "input-1-type": "text", "input-2-type": "number" }),
                true,
            ),
        ]);
    }

    #[test]
    fn true_and_false_compare_as_true_and_false() {
        let boolean = |a: Value, op: &str, b: Value| json!({ "input-1": a, "operator": op, "input-2": b, "input-1-type": "boolean", "input-2-type": "boolean" });
        check_all(&[
            (
                "true is true",
                boolean(json!(true), "==", json!(true)),
                true,
            ),
            (
                "the text true is true",
                boolean(json!("true"), "==", json!("true")),
                true,
            ),
            (
                "True is not",
                boolean(json!("True"), "==", json!(true)),
                false,
            ),
            (
                "the text null is false",
                boolean(Value::Null, "!=", json!("false")),
                false,
            ),
            (
                "nothing is false",
                json!({ "operator": "==", "input-2": "false", "input-1-type": "boolean", "input-2-type": "boolean" }),
                true,
            ),
            (
                "true is more than false",
                boolean(json!(true), ">", json!(false)),
                true,
            ),
            (
                "false is less than true",
                boolean(json!("no"), "<", json!("true")),
                true,
            ),
            (
                "true or false wins over a number",
                json!({ "input-1": "true", "operator": "==", "input-2": "1", "input-1-type": "boolean", "input-2-type": "number" }),
                false,
            ),
            (
                "true is not null",
                json!({ "input-1": "true", "operator": "==", "input-2": "1", "input-1-type": "boolean", "input-2-type": "null" }),
                false,
            ),
            (
                "a number meets true or false as true or false",
                json!({ "input-1": "1", "operator": "==", "input-2": "true", "input-1-type": "number", "input-2-type": "boolean" }),
                false,
            ),
        ]);
    }

    #[test]
    fn null_and_undefined_ignore_what_they_hold() {
        let typed = |op: &str, t1: Option<&str>, t2: &str| {
            let mut args = json!({ "input-1": "anything", "operator": op, "input-2": "x", "input-2-type": t2 });
            if let (Some(t1), Some(map)) = (t1, args.as_object_mut()) {
                map.insert("input-1-type".to_string(), json!(t1));
            }
            args
        };
        check_all(&[
            (
                "text is not null",
                json!({ "input-1": "", "operator": "==", "input-2": "null", "input-2-type": "null" }),
                false,
            ),
            (
                "text is not undefined",
                typed("!=", None, "undefined"),
                true,
            ),
            (
                "null is loosely undefined",
                typed("==", Some("null"), "undefined"),
                true,
            ),
            (
                "null is not strictly undefined",
                typed("===", Some("null"), "undefined"),
                false,
            ),
            (
                "null is strictly not undefined",
                typed("!==", Some("null"), "undefined"),
                true,
            ),
            (
                "null is not more than anything",
                typed(">", Some("null"), "number"),
                false,
            ),
            (
                "text against null compares as numbers",
                json!({ "input-1": "5", "operator": ">", "input-2": "x", "input-2-type": "null" }),
                true,
            ),
            (
                "undefined is no number",
                typed(">=", Some("undefined"), "number"),
                false,
            ),
            (
                "nor at most one",
                typed("<=", Some("undefined"), "number"),
                false,
            ),
            (
                "text and a number meet as numbers",
                typed("==", Some("number"), "text"),
                true,
            ),
            (
                "a number and text as a number",
                json!({ "input-1": "7", "operator": "==", "input-2": 7, "input-1-type": "null" }),
                false,
            ),
            (
                "text equals a number it reads as",
                json!({ "input-1": "7", "operator": "==", "input-2": "7.0", "input-2-type": "Number" }),
                false,
            ),
        ]);
    }

    #[test]
    fn types_are_read_only_when_spelt_exactly() {
        assert_eq!(ValueType::parse(None), ValueType::Text);
        assert_eq!(ValueType::parse(Some(&json!("Number"))), ValueType::Text);
        assert_eq!(ValueType::parse(Some(&json!(true))), ValueType::Text);
        assert_eq!(
            ValueType::parse(Some(&json!("undefined"))),
            ValueType::Undefined
        );
        assert_eq!(
            effective_types(ValueType::Text, ValueType::Number),
            (ValueType::Number, ValueType::Number)
        );
        assert_eq!(
            effective_types(ValueType::Number, ValueType::Boolean),
            (ValueType::Boolean, ValueType::Boolean)
        );
        assert_eq!(
            effective_types(ValueType::Number, ValueType::Null),
            (ValueType::Number, ValueType::Null)
        );
        assert_eq!(
            to_condition_value(Some(&json!("-0")), ValueType::Number),
            Primitive::Number(0.0)
        );
        assert_eq!(
            to_condition_value(Some(&json!("yes")), ValueType::Boolean),
            Primitive::Bool(false)
        );
        assert_eq!(
            to_condition_value(Some(&json!(null)), ValueType::Text),
            Primitive::Text("null".to_string())
        );
        assert_eq!(
            to_condition_value(None, ValueType::Text),
            Primitive::Text(String::new())
        );
        assert_eq!(Primitive::Undefined.text(), "undefined");
        assert_eq!(Primitive::Null.text(), "null");
        assert_eq!(Primitive::Bool(true).text(), "true");
        assert!(Primitive::Undefined.number().is_nan());
        assert_eq!(Primitive::Null.number(), 0.0);
    }

    #[test]
    fn nothing_stored_compares_with_equal_to() {
        let mut cases = Vec::new();
        for operator in [
            Value::Null,
            json!(""),
            json!("   "),
            json!(0),
            json!(false),
            json!([]),
            json!([" "]),
        ] {
            cases.push((
                "same",
                json!({ "input-1": "a", "operator": operator, "input-2": "a" }),
                true,
            ));
            cases.push((
                "different",
                json!({ "input-1": "a", "operator": operator, "input-2": "b" }),
                false,
            ));
        }
        cases.push((
            "no operator at all",
            json!({ "input-1": "a", "input-2": "a" }),
            true,
        ));
        cases.push((
            "a list holding ==",
            json!({ "input-1": "a", "operator": ["=="], "input-2": "a" }),
            true,
        ));
        check_all(&cases);
    }

    #[test]
    fn comparisons_are_matched_whatever_their_capitals_and_spaces() {
        assert_eq!(
            normalize_operator_text("  Starts \u{A0}\t With "),
            "starts with"
        );
        check_all(&[
            (
                "Contains",
                json!({ "input-1": "Sev 1 outage", "operator": "Contains", "input-2": "Sev 1" }),
                true,
            ),
            (
                "IS NOT EMPTY",
                json!({ "input-1": "x", "operator": " IS NOT EMPTY " }),
                true,
            ),
            (
                "=== runs strictly",
                json!({ "input-1": "a", "operator": "===", "input-2": "a" }),
                true,
            ),
        ]);
    }

    #[test]
    fn a_comparison_the_step_does_not_know_fails_with_a_sentence() {
        let operators = [
            json!("is roughly"),
            json!("equal to"),
            json!("== input2; while (true) {} //"),
            json!("&&"),
            json!("{{local.variables.OPERATOR}}"),
            json!(5),
            json!(true),
            json!({ "op": "==" }),
        ];
        let actual: Vec<_> = operators
            .iter()
            .map(|operator| {
                condition(&json!({ "input-1": "a", "operator": operator, "input-2": "a" }))
            })
            .collect();
        let expected: Vec<Result<bool, String>> = [
            "is roughly",
            "equal to",
            "== input2; while (true) {} //",
            "&&",
            "{{local.variables.OPERATOR}}",
            "5",
            "true",
            "[object Object]",
        ]
        .iter()
        .map(|text| Err(format!("If / Else cannot compare with \"{text}\". Open the step and choose a comparison, such as is equal to.")))
        .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn is_empty_and_is_not_empty_look_at_the_value_to_check_only() {
        let empty = [
            None,
            Some(Value::Null),
            Some(json!("")),
            Some(json!("   \n ")),
            Some(json!("[]")),
            Some(json!("{}")),
            Some(json!("{\n}")),
            Some(json!("[ ]\u{A0}")),
            Some(json!(
                "{{local.components.webhook-1.returnValues.request-body.environment}}"
            )),
            Some(json!("{{ global.variables.MISSING }}")),
            Some(json!([])),
            Some(json!({})),
        ];
        let not_empty = [
            json!("production"),
            json!(0),
            json!("0"),
            json!(false),
            json!("false"),
            json!("null"),
            json!("[1]"),
            json!("{\"a\":1}"),
            json!("{not json"),
            json!("env: {{local.variables.ENV}}"),
            json!("{{name}}"),
            json!("{{local.a}}}"),
            json!("{{{local.a}}"),
            json!("{{}"),
            json!([1]),
            json!({ "a": 1 }),
        ];
        let mut cases = Vec::new();
        for value in &empty {
            let mut args =
                json!({ "operator": "is empty", "input-2": "something", "input-1-type": "number" });
            if let (Some(value), Some(map)) = (value, args.as_object_mut()) {
                map.insert("input-1".to_string(), value.clone());
            }
            cases.push(("empty", args.clone(), true));
            args["operator"] = json!("is not empty");
            cases.push(("empty, so not not empty", args, false));
        }
        for value in &not_empty {
            cases.push((
                "not empty",
                json!({ "input-1": value, "operator": "is empty" }),
                false,
            ));
            cases.push((
                "so not empty",
                json!({ "input-1": value, "operator": "is not empty" }),
                true,
            ));
        }
        check_all(&cases);
    }

    #[test]
    fn if_else_takes_yes_or_no_and_says_why_it_could_not_check() {
        let mut logs = StepLog::default();
        let yes = run_if_else(
            &Map::from_iter([("input-1".to_string(), json!("a"))]),
            &mut logs,
        );
        assert_eq!(
            yes.map(|outcome| outcome.execute_port).ok(),
            Some("no".to_string())
        );
        let args = Map::from_iter([
            ("input-1".to_string(), json!("a")),
            ("input-2".to_string(), json!("a")),
        ]);
        let yes = run_if_else(&args, &mut logs);
        assert_eq!(
            yes.map(|outcome| outcome.execute_port).ok(),
            Some("yes".to_string())
        );
        assert!(logs.is_empty());

        let broken = Map::from_iter([("operator".to_string(), json!("&&"))]);
        let message = "If / Else cannot compare with \"&&\". Open the step and choose a comparison, such as is equal to.";
        let failed = run_if_else(&broken, &mut logs).map_err(|err| err.to_string());
        assert_eq!(failed.err(), Some(message.to_string()));
        assert_eq!(logs, ["Could not check the condition.", message]);
    }

    /// Runs a Switch / Case step: the port it took and its log, or the error
    /// and its log.
    fn switch(args: Value) -> (Result<String, String>, Vec<String>) {
        switch_configured(args, None)
    }

    fn switch_configured(
        args: Value,
        configured: Option<Value>,
    ) -> (Result<String, String>, Vec<String>) {
        let mut logs = StepLog::default();
        let args = args.as_object().cloned().unwrap_or_default();
        let configured = configured.as_ref().and_then(Value::as_object);
        let outcome = run_switch(&args, configured, &mut logs);
        let result = outcome
            .map(|outcome| {
                assert_eq!(outcome.execute_port_reason.as_ref(), logs.last());
                outcome.execute_port
            })
            .map_err(|err| err.to_string());
        (result, logs.to_vec())
    }

    #[test]
    fn switch_compares_the_value_with_each_case_in_turn() {
        let cases = json!([
            { "id": "low", "comparison": "<", "value": "300", "compareAs": "number" },
            { "id": "client", "comparison": "<", "value": "500", "compareAs": "number" },
            { "id": "server", "comparison": ">=", "value": "500", "compareAs": "number" }
        ]);
        let (port, logs) = switch(json!({ "value": "503", "cases": cases }));
        assert_eq!(port, Ok("server".to_string()));
        assert_eq!(
            logs,
            [
                "Case 1 (is less than 300): no match.",
                "Case 2 (is less than 500): no match.",
                "Case 3 (is greater than or equal to 500): matched.",
                "Case 3 matched: the value is greater than or equal to 500. Cases 1 and 2 did not."
            ]
        );
        let (port, logs) = switch(json!({ "value": 404, "cases": cases }));
        assert_eq!(port, Ok("client".to_string()));
        assert_eq!(
            logs.last().map(String::as_str),
            Some("Case 2 matched: the value is less than 500. Case 1 did not.")
        );
        let (port, logs) = switch(json!({ "value": 200, "cases": cases }));
        assert_eq!(port, Ok("low".to_string()));
        assert_eq!(
            logs,
            [
                "Case 1 (is less than 300): matched.",
                "Case 1 matched: the value is less than 300."
            ]
        );

        let many = json!([{}, {}, {}, {}, { "comparison": "contains", "value": "b" }]);
        let (port, logs) = switch(json!({ "value": "abc", "cases": many }));
        assert_eq!(port, Ok("case-5".to_string()));
        assert_eq!(
            logs.last().map(String::as_str),
            Some("Case 5 matched: the value contains “b”. Cases 1 to 4 did not.")
        );
    }

    /// As Node's step answered: a case is named as it is written in the settings, never by what a
    /// variable in it holds.
    #[test]
    fn a_switch_names_its_cases_as_they_are_configured() {
        let monitor = "{{local.components.incident-on-create-1.returnValues.model.monitor.name}}";
        let configured = json!({ "cases": [
            { "id": "a", "comparison": "==", "value": "{{local.variables.token}}" },
            { "id": "b", "comparison": "contains", "value": format!("api {monitor}!") },
        ] });
        let run = |value: &str, token: &str, configured: &Value| {
            let cases = json!([
                { "id": "a", "comparison": "==", "value": token },
                { "id": "b", "comparison": "contains", "value": "api hunter!" },
            ]);
            switch_configured(
                json!({ "value": value, "cases": cases }),
                Some(configured.clone()),
            )
        };
        let (port, logs) = run("hunter2", "hunter2", &configured);
        assert_eq!(port, Ok("a".to_string()));
        assert_eq!(
            logs,
            [
                "Case 1 (token): matched.",
                "Case 1 matched: the value is equal to token."
            ]
        );
        let (port, logs) = run("an api hunter!", "hunter3", &configured);
        assert_eq!(port, Ok("b".to_string()));
        assert_eq!(
            logs,
            [
                "Case 1 (token): no match.",
                "Case 2 (contains api monitor.name!): matched.",
                "Case 2 matched: the value contains api monitor.name!. Case 1 did not."
            ]
        );
        // A list of cases that is itself a variable.
        let variable = json!({ "cases": "{{local.variables.cases}}" });
        let (port, logs) = run("hunter2", "hunter2", &variable);
        assert_eq!(port, Ok("a".to_string()));
        assert_eq!(logs, ["Case 1 (Case 1): matched.", "Case 1 matched."]);
    }

    #[test]
    fn switch_reads_the_value_to_check_from_value() {
        let cases = json!([{ "id": "c-prod", "comparison": "==", "value": "prod" }]);
        let (port, _) = switch(json!({ "value": "prod", "cases": cases }));
        assert_eq!(port, Ok("c-prod".to_string()));
        let (port, logs) =
            switch(json!({ "value-to-check": "prod", "input-1": "prod", "cases": cases }));
        assert_eq!(port, Ok("default".to_string()));
        assert_eq!(
            logs,
            [
                "Case 1 (prod): no match.",
                "The one case did not match, so the step took Default."
            ]
        );
    }

    #[test]
    fn switch_takes_default_when_no_case_matches_or_there_are_none() {
        let none = "This step has no cases, so it took Default.";
        for cases in [
            Value::Null,
            json!(""),
            json!("  \n"),
            json!([]),
            json!(["not a case", 5]),
        ] {
            let (port, logs) = switch(json!({ "value": "x", "cases": cases }));
            assert_eq!(
                (port, logs),
                (Ok("default".to_string()), vec![none.to_string()])
            );
        }
        let (port, logs) = switch(json!({ "value": "x" }));
        assert_eq!(
            (port, logs),
            (Ok("default".to_string()), vec![none.to_string()])
        );

        let cases = json!("[{\"value\": \"a\"}, {\"value\": \"b\"}, {\"value\": \"c\"}]");
        let (port, logs) = switch(json!({ "value": "x", "cases": cases }));
        assert_eq!(port, Ok("default".to_string()));
        assert_eq!(
            logs.last().map(String::as_str),
            Some("None of the 3 cases matched, so the step took Default.")
        );
    }

    #[test]
    fn switch_reads_each_case_as_text() {
        // A stored null is blank, not the text null.
        let (port, _) = switch(json!({ "value": "", "cases": [{ "id": "blank", "value": null }] }));
        assert_eq!(port, Ok("blank".to_string()));
        let (port, _) =
            switch(json!({ "value": "null", "cases": [{ "id": "blank", "value": null }] }));
        assert_eq!(port, Ok("default".to_string()));
        // Numbers, lists and objects as JavaScript writes them.
        let cases = json!([
            { "id": "five", "comparison": "==", "value": 5.0 },
            { "id": "list", "comparison": "==", "value": [1, 2], "compareAs": ["number"] }
        ]);
        assert_eq!(
            switch(json!({ "value": "5", "cases": cases })).0,
            Ok("five".to_string())
        );
        assert_eq!(
            switch(json!({ "value": "[1,2]", "cases": cases })).0,
            Ok("list".to_string())
        );
    }

    #[test]
    fn switch_cases_that_are_not_a_list_fail_the_run() {
        let message = "The cases of this Switch / Case could not be read: they are not a list. Open the step and save its cases again.";
        for cases in [
            json!({ "id": "a" }),
            json!("not json"),
            json!("{\"id\": \"a\"}"),
            json!(5),
            json!(true),
        ] {
            let (port, logs) = switch(json!({ "value": "x", "cases": cases }));
            assert_eq!(port, Err(message.to_string()));
            assert_eq!(logs, ["Could not read the cases."]);
        }
    }

    #[test]
    fn switch_checks_every_comparison_before_comparing() {
        let cases = json!([
            { "comparison": "==", "value": "a" },
            { "comparison": "is roughly", "value": "b" }
        ]);
        let (port, logs) = switch(json!({ "value": "a", "cases": cases }));
        let message = "Switch / Case cannot compare case 2 with \"is roughly\". Open the step and choose a comparison for it, such as is equal to.";
        assert_eq!(port, Err(message.to_string()));
        assert_eq!(logs, ["Could not check the cases.", message]);

        // A long comparison is quoted cut short, at a whole character.
        let long = format!("{}  {}", "\u{1F600}".repeat(57), "b".repeat(20));
        let (port, _) = switch(json!({ "value": "a", "cases": [{ "comparison": long }] }));
        let quoted = format!("{}…", "\u{1F600}".repeat(57));
        assert_eq!(
            port,
            Err(format!("Switch / Case cannot compare case 1 with \"{quoted}\". Open the step and choose a comparison for it, such as is equal to."))
        );
    }

    #[test]
    fn switch_cases_keep_their_ids_unless_unusable() {
        let raw = json!([
            { "id": "default" },
            { "id": "in" },
            { "id": "bad id" },
            { "id": "x".repeat(65) },
            { "id": "case-1" },
            { "id": "case-1" },
            { "id": 7 },
            "not an object",
            { "id": "x".repeat(64) },
            {}
        ]);
        let ids: Vec<String> = parse_switch_cases(Some(&raw))
            .unwrap_or_default()
            .into_iter()
            .map(|case| case.id)
            .collect();
        let long = "x".repeat(64);
        assert_eq!(
            ids,
            [
                "case-2",
                "case-3",
                "case-4",
                "case-5",
                "case-1",
                "case-6",
                "case-7",
                long.as_str(),
                "case-8"
            ]
        );
    }

    #[test]
    fn short_text_is_left_alone() {
        assert_eq!(shorten("abc", 3), "abc");
        assert_eq!(shorten("abcd", 3), "ab…");
        assert_eq!(list_case_numbers(1), "Case 1");
    }
}
