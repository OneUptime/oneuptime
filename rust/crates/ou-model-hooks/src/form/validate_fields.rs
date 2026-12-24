//! Validation of `Form.fields` (questions, target fields, custom fields, submitter fields,
//! conditional visibility rules, and target-required fields).

use super::schema::{find_target_field, target_fields, FormTargetType};
use super::*;
use crate::js;
use serde_json::{Map, Value};
use std::collections::HashSet;

pub(super) fn is_valid_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

pub(super) fn normalize_uuid_value(value: &Value) -> Option<String> {
    let raw = match value {
        Value::String(s) => Some(s.as_str()),
        Value::Object(map) if map.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
            map.get("value").and_then(Value::as_str)
        }
        _ => None,
    }?;
    let normalized = js::trim(raw).to_ascii_lowercase();
    is_valid_uuid(&normalized).then_some(normalized)
}

pub(super) fn is_valid_field_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

fn describe_form_field(index: usize, label: Option<&Value>) -> String {
    let text = label
        .and_then(Value::as_str)
        .map(js::trim)
        .map(|s| js::slice(s, 60))
        .unwrap_or("");
    if text.is_empty() {
        format!("Question {}", index + 1)
    } else {
        format!("Question {} (\"{text}\")", index + 1)
    }
}

fn parse_dropdown_options(serialized: Option<&str>) -> Vec<String> {
    let Some(raw) = serialized else {
        return Vec::new();
    };
    let trimmed = js::trim(raw);
    if trimmed.is_empty() {
        return Vec::new();
    }

    if trimmed.starts_with('[') {
        if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(trimmed) {
            let is_structured = items.iter().any(|item| {
                item.as_object()
                    .is_some_and(|obj| obj.contains_key("color"))
            });
            if is_structured {
                return items
                    .iter()
                    .filter_map(|item| match item {
                        Value::String(s) => {
                            let v = js::trim(s);
                            (!v.is_empty()).then(|| v.to_string())
                        }
                        Value::Object(obj) => obj
                            .get("value")
                            .or_else(|| obj.get("label"))
                            .and_then(Value::as_str)
                            .map(js::trim)
                            .filter(|v| !v.is_empty())
                            .map(ToString::to_string),
                        _ => None,
                    })
                    .collect();
            }
        }
    }

    trimmed
        .split('\n')
        .map(js::trim)
        .filter(|line| !line.is_empty())
        .map(ToString::to_string)
        .collect()
}

pub(super) fn format_problem_list(problems: &[String], max_listed: usize) -> String {
    let shown: String = problems
        .iter()
        .take(max_listed)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let more = problems.len().saturating_sub(max_listed);
    if more > 0 {
        let word = if more == 1 { "problem" } else { "problems" };
        format!("{shown} And {more} more {word}.")
    } else {
        shown
    }
}

/// Tracks unique field identifiers across all entries of `Form.fields`.
#[derive(Default)]
struct SeenFieldKeys {
    ids: HashSet<String>,
    target_fields: HashSet<String>,
    custom_fields: HashSet<String>,
    submitter_fields: HashSet<String>,
}

/// Validates `Form.fields` against `target_type` (`validateFormFields`).
pub fn validate_form_fields(value: &Value, target_type: FormTargetType) -> Option<String> {
    if value.is_null() {
        return None;
    }

    let Some(items) = value.as_array() else {
        return Some("Fields must be a list of questions.".to_string());
    };

    if items.len() > FORM_MAX_FIELDS {
        return Some(format!(
            "A form cannot have more than {FORM_MAX_FIELDS} questions."
        ));
    }

    let mut problems: Vec<String> = Vec::new();
    let mut seen = SeenFieldKeys::default();

    for (index, entry) in items.iter().enumerate() {
        validate_single_field_entry(index, entry, target_type, &mut seen, &mut problems);
    }

    validate_field_visibility_rules(items, &seen.ids, &mut problems);
    validate_required_target_fields(items, target_type, &mut problems);

    if problems.is_empty() {
        None
    } else {
        Some(format_problem_list(&problems, FORM_MAX_LISTED_PROBLEMS))
    }
}

fn validate_single_field_entry(
    index: usize,
    entry: &Value,
    target_type: FormTargetType,
    seen: &mut SeenFieldKeys,
    problems: &mut Vec<String>,
) {
    let Some(obj) = entry.as_object() else {
        problems.push(format!(
            "{} must be an object.",
            describe_form_field(index, None)
        ));
        return;
    };

    let name = describe_form_field(index, obj.get("label"));
    match obj.get("id").and_then(Value::as_str) {
        Some(id) if is_valid_field_id(id) => {
            if !seen.ids.insert(id.to_string()) {
                problems.push(format!("{name} has the same id as another question."));
            }
        }
        _ => {
            problems.push(format!(
                "{name} needs an id of letters, digits, \"-\" and \"_\", starting with a letter or digit, at most 64 characters."
            ));
        }
    }

    let Some(source) = obj
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| FORM_FIELD_SOURCES.contains(s))
    else {
        problems.push(format!(
            "{name} must have one of these sources: {}.",
            FORM_FIELD_SOURCES.join(", ")
        ));
        return;
    };

    // Common properties
    match obj.get("label").and_then(Value::as_str) {
        Some(label) => {
            let trimmed = js::trim(label);
            if trimmed.is_empty() {
                problems.push(format!("{name} needs a label."));
            } else if js::length(trimmed) > FORM_FIELD_LABEL_MAX_LENGTH {
                problems.push(format!(
                    "{name}: the label cannot be more than {FORM_FIELD_LABEL_MAX_LENGTH} characters."
                ));
            }
        }
        None => problems.push(format!("{name} needs a label.")),
    }

    if let Some(help) = obj.get("helpText").filter(|v| !v.is_null()) {
        match help.as_str() {
            Some(text) => {
                if js::length(js::trim(text)) > FORM_FIELD_HELP_TEXT_MAX_LENGTH {
                    problems.push(format!(
                        "{name}: the help text cannot be more than {FORM_FIELD_HELP_TEXT_MAX_LENGTH} characters."
                    ));
                }
            }
            None => problems.push(format!("{name}: the help text must be text.")),
        }
    }

    let is_required = obj.get("isRequired");
    if let Some(val) = is_required {
        if !val.is_boolean() {
            problems.push(format!("{name}: Required must be true or false."));
        }
    }

    if let Some(val) = obj.get("isHidden").filter(|v| !v.is_null()) {
        match val.as_bool() {
            None => problems.push(format!("{name}: Hidden must be true or false.")),
            Some(true) if is_required == Some(&Value::Bool(true)) => {
                problems.push(format!(
                    "{name} is hidden, so it cannot be required: nobody is asked it."
                ));
            }
            _ => {}
        }
    }

    // Source-specific checks
    match source {
        "Question" => check_question_field(obj, &name, problems),
        "TargetField" => {
            check_target_field(obj, &name, target_type, problems);
            if let Some(key) = obj
                .get("targetField")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if !seen.target_fields.insert(key.to_string()) {
                    problems.push(format!(
                        "{name} asks for a field another question already asks."
                    ));
                }
            }
        }
        "TargetCustomField" => {
            let valid = obj
                .get("customFieldId")
                .and_then(Value::as_str)
                .is_some_and(|s| is_valid_uuid(&js::trim(s).to_ascii_lowercase()));
            if !valid {
                problems.push(format!("{name} must name a custom field by its id."));
            }
            if let Some(key) = obj
                .get("customFieldId")
                .and_then(Value::as_str)
                .map(|s| s.to_ascii_lowercase())
                .filter(|s| !s.is_empty())
            {
                if !seen.custom_fields.insert(key) {
                    problems.push(format!(
                        "{name} asks for a custom field another question already asks."
                    ));
                }
            }
        }
        "Submitter" => {
            let sf = obj.get("submitterField").and_then(Value::as_str);
            if sf.is_none_or(|s| !FORM_SUBMITTER_FIELDS.contains(&s)) {
                problems.push(format!(
                    "{name} must ask for the submitter's {}.",
                    FORM_SUBMITTER_FIELDS.join(" or ").to_ascii_lowercase()
                ));
            }
            if let Some(key) = sf.filter(|s| !s.is_empty()) {
                if !seen.submitter_fields.insert(key.to_string()) {
                    problems.push(format!(
                        "{name} asks for a submitter detail another question already asks."
                    ));
                }
            }
        }
        _ => {}
    }
}

fn validate_field_visibility_rules(
    items: &[Value],
    ids: &HashSet<String>,
    problems: &mut Vec<String>,
) {
    for (index, entry) in items.iter().enumerate() {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(raw_cond) = obj.get("visibleWhen").filter(|v| !v.is_null()) else {
            continue;
        };
        let name = describe_form_field(index, obj.get("label"));
        let Some(cond) = raw_cond.as_object() else {
            problems.push(format!("{name}: visibility condition must be an object."));
            continue;
        };
        match cond.get("fieldId").and_then(Value::as_str) {
            Some(fid) if ids.contains(fid) => {
                if obj.get("id").and_then(Value::as_str) == Some(fid) {
                    problems.push(format!(
                        "{name}: a question cannot depend on its own answer."
                    ));
                }
            }
            _ => {
                problems.push(format!(
                    "{name}: visibility condition must reference another question on this form."
                ));
            }
        }
        if cond
            .get("operator")
            .and_then(Value::as_str)
            .is_none_or(|op| !FORM_FIELD_VISIBILITY_OPERATORS.contains(&op))
        {
            problems.push(format!(
                "{name}: visibility condition operator must be one of: {}.",
                FORM_FIELD_VISIBILITY_OPERATORS.join(", ")
            ));
        }
        if let Some(cond_val) = cond.get("value").filter(|v| !v.is_null()) {
            if !cond_val.is_string() {
                problems.push(format!("{name}: visibility condition value must be text."));
            }
        }
    }
}

fn validate_required_target_fields(
    items: &[Value],
    target_type: FormTargetType,
    problems: &mut Vec<String>,
) {
    for required in target_fields(target_type)
        .iter()
        .filter(|def| def.is_required_by_target && !def.has_default)
    {
        let asking = items.iter().find_map(|entry| {
            let obj = entry.as_object()?;
            let is_match = obj.get("source").and_then(Value::as_str) == Some("TargetField")
                && obj.get("targetField").and_then(Value::as_str) == Some(required.key);
            is_match.then_some(obj)
        });
        let noun = target_type.noun_with_article();
        match asking {
            None => problems.push(format!(
                "A form that creates {noun} must ask for {}.",
                required.title
            )),
            Some(obj) if obj.get("isHidden") == Some(&Value::Bool(true)) => {
                problems.push(format!(
                    "{} cannot be hidden: {noun} cannot be created without it.",
                    required.title
                ));
            }
            Some(obj) if !js::is_falsy(obj.get("visibleWhen")) => {
                problems.push(format!(
                    "{} cannot be conditional: {noun} cannot be created without it.",
                    required.title
                ));
            }
            Some(obj) if obj.get("isRequired") != Some(&Value::Bool(true)) => {
                problems.push(format!(
                    "{} must be required: {noun} cannot be created without it.",
                    required.title
                ));
            }
            Some(_) => {}
        }
    }
}

fn check_question_field(obj: &Map<String, Value>, name: &str, problems: &mut Vec<String>) {
    let Some(ty) = obj
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| FORM_QUESTION_TYPES.contains(s))
    else {
        problems.push(format!(
            "{name} must have one of these types: {}.",
            FORM_QUESTION_TYPES.join(", ")
        ));
        return;
    };

    if !FORM_CHOICE_QUESTION_TYPES.contains(&ty) {
        return;
    }

    let serialized = match obj.get("dropdownOptions") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => {
            problems.push(format!("{name}: its options must be text."));
            return;
        }
    };

    let options = parse_dropdown_options(serialized);
    if options.is_empty() {
        problems.push(format!("{name} needs at least one option to choose from."));
        return;
    }
    if options.len() > FORM_QUESTION_MAX_OPTIONS {
        problems.push(format!(
            "{name} cannot have more than {FORM_QUESTION_MAX_OPTIONS} options."
        ));
    }
    if options
        .iter()
        .any(|opt| js::length(opt) > FORM_QUESTION_OPTION_MAX_LENGTH)
    {
        problems.push(format!(
            "{name}: an option cannot be more than {FORM_QUESTION_OPTION_MAX_LENGTH} characters."
        ));
    }
    let unique: HashSet<&str> = options.iter().map(String::as_str).collect();
    if unique.len() != options.len() {
        problems.push(format!("{name} lists the same option twice."));
    }
}

fn check_target_field(
    obj: &Map<String, Value>,
    name: &str,
    target_type: FormTargetType,
    problems: &mut Vec<String>,
) {
    let def = obj
        .get("targetField")
        .and_then(Value::as_str)
        .and_then(|key| find_target_field(target_type, key));
    let Some(def) = def else {
        let keys: Vec<&str> = target_fields(target_type).iter().map(|d| d.key).collect();
        problems.push(format!(
            "{name} is linked to a field {} does not have. Fields it can be linked to: {}.",
            target_type.noun_with_article(),
            keys.join(", ")
        ));
        return;
    };

    let allowed = obj.get("allowedOptionIds");
    if def.offers.is_none() {
        let is_empty_or_absent = match allowed {
            None | Some(Value::Null) => true,
            Some(Value::Array(arr)) => arr.is_empty(),
            _ => false,
        };
        if !is_empty_or_absent {
            problems.push(format!(
                "{name}: {} is not answered by choosing, so it takes no allowed options.",
                def.title
            ));
        }
        return;
    }

    let entries = match allowed {
        None | Some(Value::Null) => &[],
        Some(Value::Array(arr)) => arr.as_slice(),
        Some(_) => {
            problems.push(format!("{name}: the allowed options must be a list."));
            return;
        }
    };

    if entries.len() > FORM_FIELD_MAX_ALLOWED_OPTIONS {
        problems.push(format!(
            "{name} cannot offer more than {FORM_FIELD_MAX_ALLOWED_OPTIONS} options."
        ));
        return;
    }

    let any_invalid = entries.iter().any(|entry| {
        entry
            .as_str()
            .is_none_or(|s| !is_valid_uuid(&js::trim(s).to_ascii_lowercase()))
    });
    if any_invalid {
        problems.push(format!("{name}: every allowed option must be an id."));
        return;
    }

    if def.must_choose_options && entries.is_empty() {
        problems.push(format!(
            "{name}: choose which {} the form offers. A public form only lists the ones you choose.",
            def.title.to_ascii_lowercase()
        ));
    }
}
