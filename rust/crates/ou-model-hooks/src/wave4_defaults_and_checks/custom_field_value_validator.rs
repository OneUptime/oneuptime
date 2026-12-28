//! Validates custom field values written onto a record against the project's
//! `*CustomField` definitions (`Common/Types/CustomField/CustomFieldValueValidator.ts`).

use super::custom_field_mapping::canonicalize_value;
use crate::custom_fields::{dates, dropdown_options};
use ou_db_pg::custom_field_files::{
    is_custom_field_value_empty, read_file_id, CUSTOM_FIELD_MAX_FILES,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const MAX_QUOTED_VALUE_LENGTH: usize = 80;
const MAX_LISTED_OPTIONS: usize = 10;

/// Minimal project custom-field definition needed for value validation.
#[derive(Debug, Clone)]
pub struct CustomFieldDefinition {
    /// Its name, which its values are kept under.
    pub name: String,
    /// Its type; text without one.
    pub custom_field_type: Option<String>,
    /// The options it offers, as they are kept.
    pub dropdown_options: Option<String>,
}

/// One validation error for a single custom field key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomFieldValueValidationError {
    /// The field.
    pub field_name: String,
    /// What is wrong with its value.
    pub message: String,
}

fn quote_value(value: &Value) -> String {
    let mut text = match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if text.chars().count() > MAX_QUOTED_VALUE_LENGTH {
        let prefix: String = text.chars().take(MAX_QUOTED_VALUE_LENGTH).collect();
        text = format!("{prefix}...");
    }
    format!("\"{text}\"")
}

/// `text` between quotes, a long one cut.
pub(crate) fn quote_str(text: &str) -> String {
    if text.chars().count() > MAX_QUOTED_VALUE_LENGTH {
        let prefix: String = text.chars().take(MAX_QUOTED_VALUE_LENGTH).collect();
        format!("\"{prefix}...\"")
    } else {
        format!("\"{text}\"")
    }
}

/// What is said of a value that is not what the field `name` holds: "a number", "a date".
pub fn value_refusal(name: &str, holds: &str, sent: &Value) -> String {
    format!(
        "{} holds {holds}, but was sent {}.",
        quote_str(name),
        quote_value(sent)
    )
}

fn list_options(options: &[String]) -> String {
    let listed = options
        .iter()
        .take(MAX_LISTED_OPTIONS)
        .map(|opt| quote_str(opt))
        .collect::<Vec<_>>()
        .join(", ");
    if options.len() > MAX_LISTED_OPTIONS {
        format!("{listed} and {} more", options.len() - MAX_LISTED_OPTIONS)
    } else {
        listed
    }
}

fn is_scalar(value: &Value) -> bool {
    match value {
        Value::String(_) | Value::Bool(_) => true,
        Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
        _ => false,
    }
}

fn scalar_to_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

fn is_number_value(value: &Value) -> bool {
    match value {
        Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return false;
            }
            trimmed.parse::<f64>().is_ok_and(f64::is_finite)
        }
        _ => false,
    }
}

fn is_boolean_value(value: &Value) -> bool {
    matches!(value, Value::Bool(_))
        || matches!(value, Value::String(s) if s == "true" || s == "false")
}

fn is_date_value(value: &Value) -> bool {
    dates::moment(value).is_some()
}

fn validate_dropdown(definition: &CustomFieldDefinition, value: &Value) -> Option<String> {
    let name = &definition.name;
    if !is_scalar(value) {
        return Some(value_refusal(name, "one of its options", value));
    }
    let options = dropdown_options::values(definition.dropdown_options.as_deref());
    let as_str = scalar_to_string(value);
    if options.is_empty() || options.contains(&as_str) {
        return None;
    }
    Some(format!(
        "{} is not one of the options for {}. Choose one of: {}.",
        quote_value(value),
        quote_str(name),
        list_options(&options)
    ))
}

fn validate_multi_select(
    definition: &CustomFieldDefinition,
    value: &Value,
    stored_value: Option<&Value>,
) -> Option<String> {
    let name = &definition.name;
    let entries: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    if entries.iter().any(|entry| !is_scalar(entry)) {
        return Some(value_refusal(name, "a list of its options", value));
    }
    let options = dropdown_options::values(definition.dropdown_options.as_deref());
    if options.is_empty() {
        return None;
    }
    let already_held: HashSet<String> = match stored_value {
        None | Some(Value::Null) => HashSet::new(),
        Some(Value::Array(items)) => items.iter().map(scalar_to_string).collect(),
        Some(other) => HashSet::from([scalar_to_string(other)]),
    };
    let not_options: Vec<String> = entries
        .iter()
        .map(|entry| scalar_to_string(entry))
        .filter(|entry| !already_held.contains(entry) && !options.contains(entry))
        .collect();
    if not_options.is_empty() {
        return None;
    }
    let verb = if not_options.len() == 1 {
        "is not one of"
    } else {
        "are not among"
    };
    Some(format!(
        "{} {verb} the options for {}. Choose from: {}.",
        list_options(&not_options),
        quote_str(name),
        list_options(&options)
    ))
}

struct FileReferences {
    is_list: bool,
    file_ids: Vec<Uuid>,
    unreadable_count: usize,
    duplicate_count: usize,
}

fn read_file_references(value: &Value) -> FileReferences {
    let (is_list, items): (bool, Vec<&Value>) = match value {
        Value::Array(arr) => (true, arr.iter().collect()),
        other => (false, vec![other]),
    };
    let mut seen = HashSet::new();
    let mut file_ids = Vec::new();
    let mut unreadable_count = 0usize;
    let mut duplicate_count = 0usize;
    for item in items {
        if let Some(id) = read_file_id(item) {
            if seen.insert(id) {
                file_ids.push(id);
            } else {
                duplicate_count += 1;
            }
        } else {
            unreadable_count += 1;
        }
    }
    FileReferences {
        is_list,
        file_ids,
        unreadable_count,
        duplicate_count,
    }
}

fn validate_file(definition: &CustomFieldDefinition, value: &Value) -> Option<String> {
    let name = &definition.name;
    let refs = read_file_references(value);
    if refs.is_list {
        return Some(format!(
            "{} holds one file, not a list: send the file's id, or {{ \"fileId\": \"<id>\" }}.",
            quote_str(name)
        ));
    }
    if refs.file_ids.len() != 1 {
        return Some(format!(
            "{} holds a file, but was sent {}. Send the file's id, or {{ \"fileId\": \"<id>\" }}.",
            quote_str(name),
            quote_value(value)
        ));
    }
    None
}

fn validate_multiple_files(definition: &CustomFieldDefinition, value: &Value) -> Option<String> {
    let name = &definition.name;
    let refs = read_file_references(value);
    if refs.unreadable_count > 0 {
        return Some(format!(
            "{} holds a list of files, but was sent {}. Send a list of file ids, or of {{ \"fileId\": \"<id>\" }}.",
            quote_str(name),
            quote_value(value)
        ));
    }
    if refs.duplicate_count > 0 {
        return Some(format!(
            "{} lists the same file more than once.",
            quote_str(name)
        ));
    }
    if refs.file_ids.len() > CUSTOM_FIELD_MAX_FILES {
        return Some(format!(
            "{} holds at most {CUSTOM_FIELD_MAX_FILES} files, but was sent {}.",
            quote_str(name),
            refs.file_ids.len()
        ));
    }
    None
}

fn validate_one_value(
    definition: &CustomFieldDefinition,
    value: &Value,
    stored_value: Option<&Value>,
) -> Option<String> {
    let name = &definition.name;
    match definition.custom_field_type.as_deref() {
        Some("Text" | "LongText" | "Markdown") => {
            (!is_scalar(value)).then(|| value_refusal(name, "text", value))
        }
        Some("Number") => (!is_number_value(value)).then(|| value_refusal(name, "a number", value)),
        Some("Boolean") => {
            (!is_boolean_value(value)).then(|| value_refusal(name, "true or false", value))
        }
        Some("Date") => (!is_date_value(value)).then(|| value_refusal(name, "a date", value)),
        Some("DateTime") => {
            (!is_date_value(value)).then(|| value_refusal(name, "a date and time", value))
        }
        Some("Dropdown") => validate_dropdown(definition, value),
        Some("MultiSelectDropdown") => validate_multi_select(definition, value, stored_value),
        Some("File") => validate_file(definition, value),
        Some("MultipleFiles") => validate_multiple_files(definition, value),
        _ => None,
    }
}

/// Validates every changed custom field value in `custom_fields` against `definitions`.
pub fn validate_custom_field_values(
    definitions: &[CustomFieldDefinition],
    custom_fields: &Value,
    stored_custom_fields: Option<&Value>,
) -> Vec<CustomFieldValueValidationError> {
    let Some(bag) = custom_fields.as_object() else {
        return Vec::new();
    };
    let stored = stored_custom_fields.and_then(Value::as_object);
    let defs_by_name: HashMap<&str, &CustomFieldDefinition> =
        definitions.iter().map(|d| (d.name.as_str(), d)).collect();

    let mut errors = Vec::new();
    for (field_name, value) in bag {
        let Some(definition) = defs_by_name.get(field_name.as_str()) else {
            continue;
        };
        if is_custom_field_value_empty(value) {
            continue;
        }
        let stored_val = stored.and_then(|m| m.get(field_name));
        if let Some(prev) = stored_val {
            if canonicalize_value(value) == canonicalize_value(prev) {
                continue;
            }
        }
        if let Some(message) = validate_one_value(definition, value, stored_val) {
            errors.push(CustomFieldValueValidationError {
                field_name: field_name.clone(),
                message,
            });
        }
    }
    errors
}

/// Formats custom field validation errors into a single API error sentence.
pub(super) fn format_custom_field_value_validation_errors(
    errors: &[CustomFieldValueValidationError],
) -> String {
    errors
        .iter()
        .map(|e| e.message.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn def(name: &str, ty: &str, opts: Option<&str>) -> CustomFieldDefinition {
        CustomFieldDefinition {
            name: name.to_string(),
            custom_field_type: Some(ty.to_string()),
            dropdown_options: opts.map(ToString::to_string),
        }
    }

    #[test]
    fn validates_types_and_skips_unchanged_or_already_held_options() {
        let defs = vec![
            def("Count", "Number", None),
            def("Env", "Dropdown", Some("prod\nstaging")),
            def("Tags", "MultiSelectDropdown", Some("alpha\nbeta")),
            def("Flag", "Boolean", None),
            def("When", "Date", None),
        ];

        // Bad number and bad dropdown rejected on create.
        let errs = validate_custom_field_values(
            &defs,
            &json!({ "Count": "banana", "Env": "dev", "Flag": "maybe", "When": "not-a-date" }),
            None,
        );
        assert_eq!(errs.len(), 4);

        // Unchanged bad value passes on update!
        let stored = json!({ "Count": "banana", "Tags": ["removed-opt", "alpha"] });
        let errs2 = validate_custom_field_values(
            &defs,
            &json!({ "Count": "banana", "Tags": ["removed-opt", "beta"], "Flag": "true", "When": "2026-01-05" }),
            Some(&stored),
        );
        assert!(errs2.is_empty(), "{errs2:?}");

        // Adding a brand new unknown option to MultiSelectDropdown is rejected.
        let errs3 = validate_custom_field_values(
            &defs,
            &json!({ "Tags": ["removed-opt", "unknown"] }),
            Some(&stored),
        );
        assert_eq!(errs3.len(), 1);
        assert!(errs3[0].message.contains("\"unknown\""));
    }

    #[test]
    fn a_date_is_taken_however_it_is_written_and_what_is_no_date_is_refused() {
        let fields = [def("Due", "Date", None), def("Called", "DateTime", None)];
        for written in [
            "2026-10-01T14:30:00.000Z",
            "2026-10-01T14:30:00+02:00",
            "2026-10-01T14:30Z",
            "2026-10-01T14:30+02:00",
            "2026-10-01T14:30:00.000+0200",
            "2026-10-01T14:30",
            "2026-10-01 14:30:00",
            "2026-10-01",
            "2026-10",
            "10/01/2026",
            "Oct 1, 2026",
        ] {
            let sent = json!({ "Due": written, "Called": written });
            let errors = validate_custom_field_values(&fields, &sent, None);
            assert!(errors.is_empty(), "{errors:?}");
        }

        let sent = json!({ "Due": "next week", "Called": 5 });
        let errors = validate_custom_field_values(&fields, &sent, None);
        let mut messages: Vec<&str> = errors.iter().map(|error| error.message.as_str()).collect();
        messages.sort_unstable();
        assert_eq!(
            messages,
            [
                r#""Called" holds a date and time, but was sent "5"."#,
                r#""Due" holds a date, but was sent "next week"."#,
            ]
        );
    }

    #[test]
    fn a_field_of_files_is_given_files_each_once_and_not_too_many() {
        let fields = [
            def("Log", "File", None),
            def("Evidence", "MultipleFiles", None),
        ];
        let id = |number: usize| Uuid::from_u128(number as u128).to_string();
        let files = |count: usize| (1..=count).map(id).collect::<Vec<_>>();
        let (most, too_many) = (CUSTOM_FIELD_MAX_FILES, CUSTOM_FIELD_MAX_FILES + 1);
        let told_of_too_many =
            format!(r#""Evidence" holds at most {most} files, but was sent {too_many}."#);
        for (sent, told) in [
            (json!({ "Log": id(1) }), ""),
            (json!({ "Log": { "fileId": id(1) } }), ""),
            (
                json!({ "Log": [id(1)] }),
                r#""Log" holds one file, not a list"#,
            ),
            (
                json!({ "Log": "app.log" }),
                r#""Log" holds a file, but was sent "app.log"."#,
            ),
            (json!({ "Evidence": id(1) }), ""),
            (json!({ "Evidence": [id(1), { "fileId": id(2) }] }), ""),
            (json!({ "Evidence": files(most) }), ""),
            (json!({ "Evidence": files(too_many) }), &told_of_too_many),
            (
                json!({ "Evidence": [id(1), "screen.png"] }),
                r#""Evidence" holds a list of files, but was sent"#,
            ),
            (
                json!({ "Evidence": [id(1), { "fileId": id(1) }] }),
                r#""Evidence" lists the same file more than once."#,
            ),
        ] {
            let errors = validate_custom_field_values(&fields, &sent, None);
            let refused = format_custom_field_value_validation_errors(&errors);
            assert!(refused.starts_with(told), "{sent}: {refused}");
            assert_eq!(refused.is_empty(), told.is_empty(), "{sent}: {refused}");
        }
    }
}
