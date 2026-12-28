//! A Switch / Case step's cases as the Builder reads them (Node's `Components/SwitchCases` and
//! `ConditionComparison`): what each asks in If / Else's words, what its output is called,
//! the step's outputs, and the cases that repeat an earlier one. The cases are read as the
//! runner reads them ([`crate::condition::parse_switch_cases`]).

use serde_json::{Map, Value};

use super::catalog::Port;
use super::template_syntax::{
    parse_reference_path, parse_template_expressions, ReferenceRootType, TemplateExpressionKind,
};
use crate::condition::{
    effective_types, parse_switch_cases, resolve_operator, Comparison, Operator, SwitchCase,
    ValueType, SENTENCE_VALUE_MAX_LENGTH,
};

/// The setting that holds a Switch / Case's cases (`SWITCH_ARGUMENT_IDS.cases`).
pub const SWITCH_CASES_ARGUMENT_ID: &str = "cases";
/// The Switch / Case step (`ComponentID.Switch`).
pub const SWITCH_COMPONENT_ID: &str = "switch";
/// Its output when no case matches (`SWITCH_DEFAULT_PORT`).
const SWITCH_DEFAULT_PORT_ID: &str = "default";
const SWITCH_DEFAULT_PORT_TITLE: &str = "Default";
const SWITCH_DEFAULT_PORT_DESCRIPTION: &str = "Runs next when no case matches.";
/// How long a case's name on the canvas gets (`SWITCH_CASE_LABEL_MAX_LENGTH`).
const SWITCH_CASE_LABEL_MAX_LENGTH: usize = 40;
/// How much text is read for its references (`MAX_TEXT_TO_READ`).
const MAX_TEXT_TO_READ: usize = 2000;

/// What a comparison works on (`ConditionComparisonKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparisonKind {
    /// is equal to, is not equal to.
    Equality,
    /// contains and the like.
    Text,
    /// is greater than and the like.
    Order,
    /// is empty, is not empty.
    Presence,
    /// is true, is false.
    TrueOrFalse,
}

/// One of If / Else's comparisons, in its settings' words (`ConditionComparison`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConditionComparison {
    /// Its id (`ConditionComparisonId`): "==", "contains", "is true", ...
    pub id: &'static str,
    /// Its words, as in "If <value> <label> <value>".
    pub label: &'static str,
    /// What is stored for it.
    operator: Operator,
    /// What it works on.
    pub kind: ComparisonKind,
    /// Whether it is compared with a second value.
    pub uses_compare_with: bool,
}

const fn comparison(
    id: &'static str,
    label: &'static str,
    operator: Operator,
    kind: ComparisonKind,
    uses_compare_with: bool,
) -> ConditionComparison {
    ConditionComparison {
        id,
        label,
        operator,
        kind,
        uses_compare_with,
    }
}

/// `CONDITION_COMPARISONS`, in their order.
const CONDITION_COMPARISONS: [ConditionComparison; 14] = [
    comparison(
        "==",
        "is equal to",
        Operator::Compare(Comparison::EqualTo),
        ComparisonKind::Equality,
        true,
    ),
    comparison(
        "!=",
        "is not equal to",
        Operator::Compare(Comparison::NotEqualTo),
        ComparisonKind::Equality,
        true,
    ),
    comparison(
        "contains",
        "contains",
        Operator::Compare(Comparison::Contains),
        ComparisonKind::Text,
        true,
    ),
    comparison(
        "does not contain",
        "does not contain",
        Operator::Compare(Comparison::DoesNotContain),
        ComparisonKind::Text,
        true,
    ),
    comparison(
        "starts with",
        "starts with",
        Operator::Compare(Comparison::StartsWith),
        ComparisonKind::Text,
        true,
    ),
    comparison(
        "ends with",
        "ends with",
        Operator::Compare(Comparison::EndsWith),
        ComparisonKind::Text,
        true,
    ),
    comparison(
        ">",
        "is greater than",
        Operator::Compare(Comparison::GreaterThan),
        ComparisonKind::Order,
        true,
    ),
    comparison(
        ">=",
        "is greater than or equal to",
        Operator::Compare(Comparison::GreaterThanOrEqualTo),
        ComparisonKind::Order,
        true,
    ),
    comparison(
        "<",
        "is less than",
        Operator::Compare(Comparison::LessThan),
        ComparisonKind::Order,
        true,
    ),
    comparison(
        "<=",
        "is less than or equal to",
        Operator::Compare(Comparison::LessThanOrEqualTo),
        ComparisonKind::Order,
        true,
    ),
    comparison(
        "is empty",
        "is empty",
        Operator::IsEmpty,
        ComparisonKind::Presence,
        false,
    ),
    comparison(
        "is not empty",
        "is not empty",
        Operator::IsNotEmpty,
        ComparisonKind::Presence,
        false,
    ),
    comparison(
        "is true",
        "is true",
        Operator::Compare(Comparison::EqualTo),
        ComparisonKind::TrueOrFalse,
        false,
    ),
    comparison(
        "is false",
        "is false",
        Operator::Compare(Comparison::EqualTo),
        ComparisonKind::TrueOrFalse,
        false,
    ),
];

/// The operator a case's stored comparison resolves to, none for one the step does not know
/// (`resolveConditionOperator`).
fn resolved(switch_case: &SwitchCase) -> Option<Operator> {
    resolve_operator(Some(&Value::String(switch_case.comparison.clone()))).ok()
}

/// How a case's two values are compared (`getEffectiveConditionTypes(compareAs, compareAs)`).
fn compare_types(switch_case: &SwitchCase) -> (ValueType, ValueType) {
    let value_type = ValueType::parse(Some(&Value::String(switch_case.compare_as.clone())));
    effective_types(value_type, value_type)
}

/// The comparison a case reads as, in If / Else's words, or none when its stored comparison
/// is not one the step knows (`getSwitchCaseComparison`, `comparisonForStoredCondition`):
/// `===` and `!==` read as is equal to and is not equal to, and `==` with true or false
/// compared as true or false as is true and is false.
pub(crate) fn switch_case_comparison(
    switch_case: &SwitchCase,
) -> Option<&'static ConditionComparison> {
    let operator = resolved(switch_case)?;
    let base = match operator {
        Operator::Compare(Comparison::StrictEqualTo) => Operator::Compare(Comparison::EqualTo),
        Operator::Compare(Comparison::StrictNotEqualTo) => {
            Operator::Compare(Comparison::NotEqualTo)
        }
        other => other,
    };
    if operator == Operator::Compare(Comparison::EqualTo) {
        let (value_to_check, compare_with) = compare_types(switch_case);
        let fixed = match switch_case.value.as_str() {
            "true" => Some("is true"),
            "false" => Some("is false"),
            _ => None,
        };
        if let Some(fixed) = fixed {
            if value_to_check == ValueType::Boolean && compare_with == ValueType::Boolean {
                return CONDITION_COMPARISONS
                    .iter()
                    .find(|comparison| comparison.id == fixed);
            }
        }
    }
    CONDITION_COMPARISONS.iter().find(|comparison| {
        comparison.operator == base && comparison.kind != ComparisonKind::TrueOrFalse
    })
}

fn is_blank(text: &str) -> bool {
    super::js_trim(text).is_empty()
}

/// Whether a case says what it compares (`isSwitchCaseSetUp`): a comparison the step knows,
/// and a value to compare with when that comparison uses one.
pub(crate) fn is_switch_case_set_up(switch_case: &SwitchCase) -> bool {
    switch_case_comparison(switch_case)
        .is_some_and(|comparison| !comparison.uses_compare_with || !is_blank(&switch_case.value))
}

/// The plain names a field can have, which a short name reads with the field before it.
const GENERIC_FIELD_NAMES: [&str; 8] =
    ["name", "id", "_id", "value", "title", "text", "key", "type"];

/// A reference in a word or two (`shortReferenceName`): a variable by its name, a step's value
/// by the last field it reads, with the one before it when the last is as plain as "name".
fn short_reference_name(inner: &str) -> String {
    let parsed = parse_reference_path(inner);
    match parsed.root_type {
        ReferenceRootType::LocalVariable | ReferenceRootType::GlobalVariable => {
            return parsed.variable_name.unwrap_or_else(|| inner.to_string())
        }
        ReferenceRootType::ComponentReturnValue => {}
        ReferenceRootType::Unknown => return inner.to_string(),
    }
    let segments: Vec<&str> = inner.split('.').skip(4).collect();
    match segments.as_slice() {
        [] => parsed.component_id.unwrap_or_else(|| inner.to_string()),
        [only] => (*only).to_string(),
        [.., before, last] if GENERIC_FIELD_NAMES.contains(&super::js_lower(last).as_str()) => {
            format!("{before}.{last}")
        }
        [.., last] => (*last).to_string(),
    }
}

/// A value in words (`nameTemplateValue`): each reference by its short name, the rest as
/// typed.
fn name_template_value(text: &str) -> String {
    let readable = super::shorten(text, MAX_TEXT_TO_READ);
    if !readable.contains("{{") {
        return readable;
    }
    let mut named = String::new();
    let mut position = 0;
    for expression in parse_template_expressions(&readable) {
        if expression.kind != TemplateExpressionKind::Reference {
            continue;
        }
        named.push_str(readable.get(position..expression.start).unwrap_or_default());
        named.push_str(&short_reference_name(&expression.inner));
        position = expression.end;
    }
    named.push_str(readable.get(position..).unwrap_or_default());
    named
}

/// What a case's output is called on the canvas (`getSwitchCaseLabel`): the value it matches
/// for is equal to, the comparison and the value for the rest, the comparison alone for one
/// with no value, and "Case N" until it says what it compares.
pub(crate) fn switch_case_label(switch_case: &SwitchCase, index: usize) -> String {
    let case_number = || format!("Case {}", index + 1);
    let Some(comparison) = switch_case_comparison(switch_case) else {
        return case_number();
    };
    if !comparison.uses_compare_with {
        return comparison.label.to_string();
    }
    let named = name_template_value(&switch_case.value);
    let value = super::js_trim(&named);
    if value.is_empty() {
        return case_number();
    }
    let label = if comparison.id == "==" {
        value.to_string()
    } else {
        format!("{} {value}", comparison.label)
    };
    super::shorten(&label, SWITCH_CASE_LABEL_MAX_LENGTH)
}

/// Whether a value refers to a step's value or a variable (`hasReference`).
fn has_reference(text: &str) -> bool {
    parse_template_expressions(&super::shorten(text, MAX_TEXT_TO_READ))
        .iter()
        .any(|expression| expression.kind == TemplateExpressionKind::Reference)
}

/// A case's value as a sentence quotes it (`quoteCaseValue`): a number compared as a number, and
/// true or false compared as true or false, as they are, a reference by its name, and anything
/// else in quotes, so that its spaces and capitals show.
fn quote_case_value(switch_case: &SwitchCase) -> String {
    let raw = switch_case.value.as_str();
    if has_reference(raw) {
        return super::shorten(&name_template_value(raw), SENTENCE_VALUE_MAX_LENGTH);
    }
    let reads_as_itself = match compare_types(switch_case).1 {
        ValueType::Number => !is_blank(raw) && !crate::js::string_to_number(raw).is_nan(),
        ValueType::Boolean => matches!(raw, "true" | "false"),
        _ => false,
    };
    if reads_as_itself {
        return raw.to_string();
    }
    format!("“{}”", super::shorten(raw, SENTENCE_VALUE_MAX_LENGTH))
}

/// What a case asks of the value, in If / Else's words (`describeSwitchCaseCondition`): "is equal
/// to “Critical Incident”", "is greater than 500", "is empty". None while it does not say.
pub(crate) fn switch_case_condition(switch_case: &SwitchCase) -> Option<String> {
    let comparison = switch_case_comparison(switch_case)?;
    if !comparison.uses_compare_with {
        return Some(comparison.label.to_string());
    }
    (!is_blank(&switch_case.value))
        .then(|| format!("{} {}", comparison.label, quote_case_value(switch_case)))
}

/// A case's output (`getSwitchCasePort`): its id, its name, and when it runs.
fn switch_case_port(switch_case: &SwitchCase, index: usize) -> Port {
    let description = match switch_case_condition(switch_case) {
        None => "Runs next when this case matches. It is not set up yet.".to_string(),
        Some(condition) if index == 0 => format!("Runs next when the value {condition}."),
        Some(condition) => {
            format!("Runs next when the value {condition} and no case above it matches.")
        }
    };
    Port {
        id: switch_case.id.clone(),
        title: switch_case_label(switch_case, index),
        description,
    }
}

/// The cases a step holds, read as the runner reads them (`parseSwitchCases`); none when they
/// are not a list.
pub(crate) fn read_switch_cases(arguments: &Map<String, Value>) -> Option<Vec<SwitchCase>> {
    parse_switch_cases(arguments.get(SWITCH_CASES_ARGUMENT_ID))
}

/// A Switch / Case's outputs from its settings (`getSwitchOutPorts`): one per case, in the
/// order they are checked, then Default.
pub fn switch_out_ports(arguments: &Map<String, Value>) -> Vec<Port> {
    let cases = read_switch_cases(arguments).unwrap_or_default();
    cases
        .iter()
        .enumerate()
        .map(|(index, switch_case)| switch_case_port(switch_case, index))
        .chain(std::iter::once(Port {
            id: SWITCH_DEFAULT_PORT_ID.to_string(),
            title: SWITCH_DEFAULT_PORT_TITLE.to_string(),
            description: SWITCH_DEFAULT_PORT_DESCRIPTION.to_string(),
        }))
        .collect()
}

/// Whether two cases ask the same of a value (`asksTheSame`): the same comparison, compared
/// the same way, with the same value where the comparison uses one.
fn asks_the_same(first: &SwitchCase, second: &SwitchCase) -> bool {
    let Some(first_operator) = resolved(first) else {
        return false;
    };
    if Some(first_operator) != resolved(second) {
        return false;
    }
    if switch_case_comparison(first).is_some_and(|c| c.kind == ComparisonKind::Presence) {
        return true;
    }
    compare_types(first).1 == compare_types(second).1 && first.value == second.value
}

/// The cases that repeat an earlier one, which can never be taken, each with the earlier one
/// it repeats (`findShadowedSwitchCases`): only cases that say what they compare count.
pub(crate) fn find_shadowed_switch_cases(cases: &[SwitchCase]) -> Vec<(usize, usize)> {
    let mut shadowed = Vec::new();
    for (index, switch_case) in cases.iter().enumerate().skip(1) {
        if !is_switch_case_set_up(switch_case) {
            continue;
        }
        if let Some(earlier) = cases[..index].iter().position(|earlier| {
            is_switch_case_set_up(earlier) && asks_the_same(earlier, switch_case)
        }) {
            shadowed.push((index, earlier));
        }
    }
    shadowed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn case(comparison: &str, value: &str, compare_as: &str) -> SwitchCase {
        SwitchCase {
            id: "case-1".to_string(),
            comparison: comparison.to_string(),
            value: value.to_string(),
            compare_as: compare_as.to_string(),
        }
    }

    #[test]
    fn a_case_reads_as_if_else_words_it() {
        let label = |c: &SwitchCase| switch_case_comparison(c).map(|c| c.label);
        assert_eq!(label(&case("==", "x", "")), Some("is equal to"));
        assert_eq!(label(&case("", "x", "")), Some("is equal to"));
        assert_eq!(label(&case("===", "x", "")), Some("is equal to"));
        assert_eq!(label(&case(" Is  Empty ", "", "")), Some("is empty"));
        assert_eq!(label(&case("==", "true", "boolean")), Some("is true"));
        assert_eq!(label(&case("==", "true", "")), Some("is equal to"));
        assert_eq!(label(&case("~=", "x", "")), None);
    }

    #[test]
    fn a_case_is_named_by_what_it_matches() {
        assert_eq!(
            switch_case_label(&case("==", "Critical Incident", ""), 0),
            "Critical Incident"
        );
        assert_eq!(
            switch_case_label(&case("contains", "timeout", ""), 1),
            "contains timeout"
        );
        assert_eq!(switch_case_label(&case("is empty", "", ""), 1), "is empty");
        assert_eq!(switch_case_label(&case("==", " ", ""), 2), "Case 3");
        assert_eq!(switch_case_label(&case("~", "x", ""), 0), "Case 1");
        assert_eq!(
            switch_case_label(
                &case(
                    "==",
                    "{{local.components.find.returnValues.model.incidentSeverity.name}}",
                    ""
                ),
                0
            ),
            "incidentSeverity.name"
        );
        assert_eq!(
            switch_case_label(&case("==", &"x".repeat(50), ""), 0),
            format!("{}…", "x".repeat(39))
        );
    }

    #[test]
    fn the_outputs_are_the_cases_then_default() {
        let arguments = json!({ "cases": [
            { "id": "case-1", "comparison": "==", "value": "A" },
            { "comparison": "==", "value": "B" },
            "not a case"
        ]});
        let ports = switch_out_ports(arguments.as_object().unwrap_or(&Map::new()));
        let ids: Vec<&str> = ports.iter().map(|port| port.id.as_str()).collect();
        assert_eq!(ids, ["case-1", "case-2", "default"]);
        assert_eq!(ports[1].title, "B");
        assert_eq!(switch_out_ports(&Map::new()).len(), 1);
    }

    /// As Node's `getSwitchOutPorts` gave them.
    #[test]
    fn an_output_says_when_the_run_goes_that_way() {
        let monitor = "{{local.components.incident-on-create-1.returnValues.model.monitor.name}}";
        let arguments = json!({ "cases": [
            { "comparison": "==", "value": "{{local.variables.token}}" },
            { "comparison": "contains", "value": format!("api {monitor}!") },
            { "comparison": "is empty", "value": "" },
            { "comparison": "==", "value": "true", "compareAs": "boolean" },
            { "comparison": "~", "value": "1" },
            { "comparison": "==", "value": " " },
            { "comparison": ">", "value": "500", "compareAs": "number" },
            { "comparison": ">", "value": "five", "compareAs": "number" },
            { "comparison": "starts with", "value": "Prod ".repeat(20) },
        ]});
        let ports = switch_out_ports(arguments.as_object().unwrap_or(&Map::new()));
        let not_set_up = "Runs next when this case matches. It is not set up yet.";
        let long = format!("starts with “Prod {}Prod…”", "Prod ".repeat(10));
        let conditions = [
            "contains api monitor.name!",
            "is empty",
            "is true",
            "",
            "",
            "is greater than 500",
            "is greater than “five”",
            &long,
        ];
        let mut expected = vec!["Runs next when the value is equal to token.".to_string()];
        expected.extend(conditions.map(|condition| match condition {
            "" => not_set_up.to_string(),
            _ => format!("Runs next when the value {condition} and no case above it matches."),
        }));
        expected.push("Runs next when no case matches.".to_string());
        let described: Vec<&str> = ports.iter().map(|port| port.description.as_str()).collect();
        assert_eq!(described, expected);
    }

    #[test]
    fn a_case_that_repeats_an_earlier_one_is_found() {
        let cases = vec![
            case("==", "A", ""),
            case("contains", "A", ""),
            case("==", "A", ""),
            case("is empty", "", ""),
            case("is empty", "x", ""),
            case("==", "", ""),
        ];
        assert_eq!(find_shadowed_switch_cases(&cases), vec![(2, 0), (4, 3)]);
        assert!(!is_switch_case_set_up(&cases[5]));
    }
}
