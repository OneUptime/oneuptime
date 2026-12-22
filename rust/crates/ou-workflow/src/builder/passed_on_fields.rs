//! Which fields of a record a step passes on to the steps after it: its Fields to pass on,
//! stored as `select` (Node's `Types/Workflow/PassedOnFields`).

use serde_json::{Map, Value};

use super::catalog::{Component, ReturnValue};

/// The record's ID, which a record step always passes on.
const ID_COLUMN: &str = "_id";
/// What joins a related record to its field: "monitor.name".
const RELATION_FIELD_SEPARATOR: char = '.';

/// The fields a record step reads, from its Fields to pass on (`selectedColumnIds`); none when
/// that cannot be told. A related record's are "relation.field", and the ID is always there.
/// An On Delete trigger has the record's ID and nothing else.
pub fn selected_column_ids(
    metadata_id: &str,
    component: &Component,
    arguments: &Map<String, Value>,
) -> Option<Vec<String>> {
    if metadata_id.ends_with("-on-delete") {
        return Some(vec![ID_COLUMN.to_string()]);
    }
    component.argument("select")?;
    let parsed;
    let select = match arguments.get("select")? {
        Value::String(text) => {
            if super::js_trim(text).is_empty() {
                return None;
            }
            parsed = serde_json::from_str::<Value>(text).ok()?;
            &parsed
        }
        other => other,
    };
    let select = select.as_object()?;
    let mut ids: Vec<String> = Vec::new();
    for (key, value) in select {
        if !crate::js::is_truthy(value) {
            continue;
        }
        ids.push(key.clone());
        if let Value::Object(fields) = value {
            for (sub_key, sub_value) in fields {
                if crate::js::is_truthy(sub_value) {
                    ids.push(format!("{key}{RELATION_FIELD_SEPARATOR}{sub_key}"));
                }
            }
        }
    }
    if ids.is_empty() {
        return None;
    }
    if !ids.iter().any(|id| id == ID_COLUMN) {
        ids.insert(0, ID_COLUMN.to_string());
    }
    Some(ids)
}

/// The name a path's segment starts with: "items" of "items[0]" (`fieldNameOf`).
fn field_name_of(segment: &str) -> &str {
    let end = segment
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or(segment.len());
    segment.get(..end).unwrap_or_default()
}

/// Whether a record step passes on the field a path into its record reads (`isFieldPassedOn`):
/// true when its Fields to pass on cannot be read, as nothing can be said.
fn is_field_passed_on(
    metadata_id: &str,
    component: &Component,
    arguments: &Map<String, Value>,
    path: &str,
) -> bool {
    let Some(selected) = selected_column_ids(metadata_id, component, arguments) else {
        return true;
    };
    let segments: Vec<&str> = path
        .split(RELATION_FIELD_SEPARATOR)
        .map(field_name_of)
        .collect();
    let field = segments.first().copied().unwrap_or_default();
    if field.is_empty() {
        return true;
    }
    if !selected.iter().any(|id| id == field) {
        return false;
    }
    // A related record's field is passed on only when it is named, but for its ID.
    let related_field = segments.get(1).copied().unwrap_or_default();
    let prefix = format!("{field}{RELATION_FIELD_SEPARATOR}");
    let passes_related_fields = selected.iter().any(|id| id.starts_with(&prefix));
    related_field.is_empty()
        || related_field == ID_COLUMN
        || !passes_related_fields
        || selected.contains(&format!("{prefix}{related_field}"))
}

/// The field of a record that what follows a step's value reads (`getFieldPathInRecord`):
/// past a record, the path itself; past a list of them, what follows `[n].`; none for
/// anything else.
pub fn field_path_in_record(
    return_value: Option<&ReturnValue>,
    path_past_value: &str,
) -> Option<String> {
    if path_past_value.is_empty() {
        return None;
    }
    let value_type = return_value.map(|value| value.value_type.as_str());
    if value_type == Some("Database Record") {
        return Some(path_past_value.to_string());
    }
    if value_type != Some("Database Records") || !path_past_value.starts_with('[') {
        return None;
    }
    let separator = format!("]{RELATION_FIELD_SEPARATOR}");
    path_past_value.find(&separator).map(|end| {
        path_past_value
            .get(end + separator.len()..)
            .unwrap_or_default()
            .to_string()
    })
}

/// Whether what follows a step's value reads a field of its record that the step does not
/// pass on (`readsFieldNotPassedOn`).
pub fn reads_field_not_passed_on(
    metadata_id: &str,
    component: &Component,
    arguments: &Map<String, Value>,
    return_value: Option<&ReturnValue>,
    path_past_value: &str,
) -> bool {
    field_path_in_record(return_value, path_past_value)
        .filter(|path| !path.is_empty())
        .is_some_and(|path| !is_field_passed_on(metadata_id, component, arguments, &path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::catalog::component;
    use serde_json::json;

    fn arguments(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_record_step_passes_on_what_its_select_names() -> Result<(), String> {
        let find = component("incident-find-one").ok_or("a find step")?;
        let select =
            arguments(json!({ "select": "{\"title\": true, \"monitor\": {\"name\": true}}" }));
        assert_eq!(
            selected_column_ids("incident-find-one", find, &select),
            Some(vec![
                "_id".to_string(),
                "monitor".to_string(),
                "monitor.name".to_string(),
                "title".to_string()
            ])
        );
        let model = find
            .return_values
            .iter()
            .find(|value| value.value_type == "Database Record");
        assert!(reads_field_not_passed_on(
            "incident-find-one",
            find,
            &select,
            model,
            "description"
        ));
        assert!(!reads_field_not_passed_on(
            "incident-find-one",
            find,
            &select,
            model,
            "title"
        ));
        assert!(!reads_field_not_passed_on(
            "incident-find-one",
            find,
            &select,
            model,
            "monitor._id"
        ));
        assert!(reads_field_not_passed_on(
            "incident-find-one",
            find,
            &select,
            model,
            "monitor.status"
        ));
        // A select that cannot be read says nothing.
        let unreadable = arguments(json!({ "select": "{not json" }));
        assert!(!reads_field_not_passed_on(
            "incident-find-one",
            find,
            &unreadable,
            model,
            "description"
        ));
        Ok(())
    }

    #[test]
    fn a_list_of_records_is_read_past_its_index() {
        let records = ReturnValue {
            id: "models".to_string(),
            name: "Models".to_string(),
            value_type: "Database Records".to_string(),
        };
        assert_eq!(
            field_path_in_record(Some(&records), "[0].monitor.name"),
            Some("monitor.name".to_string())
        );
        assert_eq!(field_path_in_record(Some(&records), "length"), None);
        assert_eq!(field_path_in_record(None, "title"), None);
    }
}
