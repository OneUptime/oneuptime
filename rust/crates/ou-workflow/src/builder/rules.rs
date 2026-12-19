//! What a step's settings say of each other (Node's `Types/Workflow/Component`): which
//! settings are part of the step as its others stand, which have to be filled in, and which
//! choice a Choice setting holds.

use serde_json::{Map, Value};

use super::catalog::{Argument, ArgumentChoice};
use super::template_syntax::parse_template_expressions;

/// The settings the Builder stores as a JSON document in a code editor, which a run parses
/// (`JSON_DOCUMENT_INPUT_TYPES` in `GraphLint`).
pub const JSON_DOCUMENT_INPUT_TYPES: [&str; 7] = [
    "JSON",
    "List of JSON",
    "Database Query",
    "Database Select",
    "Database Record",
    "Database Records",
    "Dictionary of String",
];

/// The settings read with JSON5's rules rather than JSON's (`JSON5_TOLERANT_INPUT_TYPES`).
const JSON5_TOLERANT_INPUT_TYPES: [&str; 4] = [
    "Dictionary of String",
    "List of JSON",
    "Database Record",
    "Database Records",
];

/// Whether a setting of this type is read as JSON5 (`isJSON5ToleratedInputType`).
pub fn is_json5_tolerated_input_type(input_type: &str) -> bool {
    JSON5_TOLERANT_INPUT_TYPES.contains(&input_type)
}

/// Whether a setting of this type holds a JSON document (`JSON_DOCUMENT_INPUT_TYPES`).
pub fn is_json_document_input_type(input_type: &str) -> bool {
    JSON_DOCUMENT_INPUT_TYPES.contains(&input_type)
}

/// Whether a value comes from an earlier step or a variable: text with a `{{...}}` in it
/// (`holdsTemplateExpression`).
pub fn holds_template_expression(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !parse_template_expressions(text).is_empty())
}

/// Whether nothing is stored: no value, `null` or `""`.
fn is_unset(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.is_empty(),
        Some(_) => false,
    }
}

/// Whether a setting is part of the step as its other settings stand now
/// (`isArgumentShown`): one with no such rule always is. The other setting is read without
/// case and without the space around it, a switch as the word it is stored as; while it takes
/// its value from an earlier step, every setting that could go with it is shown.
pub fn is_argument_shown(argument: &Argument, values: &Map<String, Value>) -> bool {
    let Some(rule) = &argument.shown_when else {
        return true;
    };
    let value = values.get(&rule.argument_id);
    if is_unset(value) {
        return rule.includes_empty;
    }
    let other = match value {
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::String(text)) => text.clone(),
        _ => return false,
    };
    let normalized = super::js_lower(super::js_trim(&other));
    if normalized.is_empty() {
        return rule.includes_empty;
    }
    if holds_template_expression(Some(&Value::String(other))) {
        return true;
    }
    rule.values
        .iter()
        .any(|value| super::js_lower(value) == normalized)
}

/// The choice a Choice setting holds (`getArgumentChoice`): the one whose value is stored,
/// without case or the space around it, or its first while nothing is; none for anything
/// else, and for a setting with no choices.
pub fn argument_choice<'a>(
    argument: &'a Argument,
    value: Option<&Value>,
) -> Option<&'a ArgumentChoice> {
    let choices = argument.choices.as_deref().unwrap_or_default();
    match value {
        None | Some(Value::Null) => choices.first(),
        Some(Value::String(text)) if super::js_trim(text).is_empty() => choices.first(),
        Some(Value::String(text)) => {
            let normalized = super::js_lower(super::js_trim(text));
            choices
                .iter()
                .find(|choice| super::js_lower(&choice.value) == normalized)
        }
        Some(_) => None,
    }
}

/// Whether a step must have this setting filled in, given what its other settings hold now
/// (`isArgumentRequired`).
pub fn is_argument_required(argument: &Argument, values: &Map<String, Value>) -> bool {
    if !argument.required || !is_argument_shown(argument, values) {
        return false;
    }
    // Shown because the setting it goes with takes its value from an earlier step: whether
    // the step reads this one is known only when it runs.
    if argument
        .shown_when
        .as_ref()
        .is_some_and(|rule| holds_template_expression(values.get(&rule.argument_id)))
    {
        return false;
    }
    let Some(rule) = &argument.not_required_when else {
        return true;
    };
    let Some(other) = values.get(&rule.argument_id).and_then(Value::as_str) else {
        return true;
    };
    let normalized = super::js_lower(
        &super::js_trim(other)
            .split(super::is_js_whitespace)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
    );
    match &rule.values {
        // Any value of the other setting makes this one unnecessary.
        None => normalized.is_empty(),
        Some(values) => !values.contains(&normalized),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::catalog::{ArgumentNotRequiredWhen, ArgumentShownWhen};
    use serde_json::json;

    fn argument(id: &str) -> Argument {
        Argument {
            id: id.to_string(),
            name: id.to_string(),
            input_type: "Text".to_string(),
            required: true,
            description: String::new(),
            placeholder: None,
            choices: None,
            linked_table: None,
            shown_when: None,
            not_required_when: None,
        }
    }

    fn values(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_setting_is_shown_by_what_another_holds() {
        let mut title = argument("title");
        title.shown_when = Some(ArgumentShownWhen {
            argument_id: "about".to_string(),
            values: vec!["alert".to_string()],
            includes_empty: false,
        });
        assert!(is_argument_shown(
            &title,
            &values(json!({ "about": " Alert " }))
        ));
        assert!(!is_argument_shown(
            &title,
            &values(json!({ "about": "incident" }))
        ));
        assert!(!is_argument_shown(&title, &values(json!({}))));
        assert!(is_argument_shown(
            &title,
            &values(json!({ "about": "{{local.variables.kind}}" }))
        ));
        // Shown by a value from an earlier step, it is not required.
        assert!(!is_argument_required(
            &title,
            &values(json!({ "about": "{{local.variables.kind}}" }))
        ));
        let mut certificate = argument("ca");
        certificate.shown_when = Some(ArgumentShownWhen {
            argument_id: "self-signed".to_string(),
            values: vec!["false".to_string()],
            includes_empty: true,
        });
        assert!(is_argument_shown(
            &certificate,
            &values(json!({ "self-signed": false }))
        ));
        assert!(is_argument_shown(&certificate, &values(json!({}))));
        assert!(!is_argument_shown(
            &certificate,
            &values(json!({ "self-signed": 1 }))
        ));
    }

    #[test]
    fn a_setting_another_makes_unnecessary_is_not_required() {
        let mut compare_with = argument("compare-with");
        compare_with.not_required_when = Some(ArgumentNotRequiredWhen {
            argument_id: "operator".to_string(),
            values: Some(vec!["is empty".to_string()]),
        });
        assert!(!is_argument_required(
            &compare_with,
            &values(json!({ "operator": "  Is   Empty " }))
        ));
        assert!(is_argument_required(
            &compare_with,
            &values(json!({ "operator": "==" }))
        ));
        assert!(is_argument_required(
            &compare_with,
            &values(json!({ "operator": 5 }))
        ));
        let mut payload = argument("json");
        payload.not_required_when = Some(ArgumentNotRequiredWhen {
            argument_id: "template".to_string(),
            values: None,
        });
        assert!(!is_argument_required(
            &payload,
            &values(json!({ "template": "abc" }))
        ));
        assert!(is_argument_required(
            &payload,
            &values(json!({ "template": " " }))
        ));
    }

    #[test]
    fn a_choice_is_read_without_case_and_an_empty_one_is_the_first() {
        let mut about = argument("about");
        about.choices = Some(vec![
            ArgumentChoice {
                value: "Incident".to_string(),
            },
            ArgumentChoice {
                value: "Alert".to_string(),
            },
        ]);
        let value = |value: Value| argument_choice(&about, Some(&value)).map(|c| c.value.clone());
        assert_eq!(value(json!(" alert ")), Some("Alert".to_string()));
        assert_eq!(value(json!("")), Some("Incident".to_string()));
        assert_eq!(
            argument_choice(&about, None).map(|c| c.value.as_str()),
            Some("Incident")
        );
        assert_eq!(value(json!("episode")), None);
        assert_eq!(value(json!(3)), None);
    }
}
