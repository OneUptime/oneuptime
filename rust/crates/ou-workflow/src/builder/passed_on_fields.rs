//! Which fields of a record a step passes on to the steps after it: its Fields to pass on,
//! stored as `select` (Node's `Types/Workflow/PassedOnFields`).

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use super::catalog::{Component, ReturnValue};

/// What a step calls the fields it passes on (`SELECT_FIELDS_NAME`).
pub(crate) const SELECT_FIELDS_NAME: &str = "Fields to pass on";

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
) -> Option<BTreeSet<String>> {
    if passes_on_only_the_id(metadata_id) {
        return Some(BTreeSet::from([ID_COLUMN.to_string()]));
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
    let mut ids = BTreeSet::new();
    for (key, value) in select {
        if !crate::js::is_truthy(value) {
            continue;
        }
        ids.insert(key.clone());
        if let Value::Object(fields) = value {
            for (sub_key, sub_value) in fields {
                if crate::js::is_truthy(sub_value) {
                    ids.insert(format!("{key}{RELATION_FIELD_SEPARATOR}{sub_key}"));
                }
            }
        }
    }
    if ids.is_empty() {
        return None;
    }
    ids.insert(ID_COLUMN.to_string());
    Some(ids)
}

/// Whether a step has the ID of its record and nothing else, because the record is gone.
pub(crate) fn passes_on_only_the_id(metadata_id: &str) -> bool {
    metadata_id.ends_with("-on-delete")
}

/// The name a path's segment starts with: "items" of "items[0]" (`fieldNameOf`).
fn field_name_of(segment: &str) -> &str {
    let end = segment
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or(segment.len());
    segment.get(..end).unwrap_or_default()
}

/// The fields a path into a record names, each as its name alone (`getFieldPathSegments`):
/// "monitor" and "name" of "monitor.name".
pub(crate) fn field_path_segments(path: &str) -> impl Iterator<Item = &str> {
    path.split(RELATION_FIELD_SEPARATOR).map(field_name_of)
}

/// Whether a step that passes on the fields `selected` passes on the one a path into its record
/// reads (`isFieldPassedOn`).
pub(crate) fn is_field_passed_on(selected: &BTreeSet<String>, path: &str) -> bool {
    let mut segments = field_path_segments(path);
    let field = segments.next().unwrap_or_default();
    if field.is_empty() {
        return true;
    }
    if !selected.contains(field) {
        return false;
    }
    // A related record's field is passed on only when it is named, but for its ID.
    let related_field = segments.next().unwrap_or_default();
    related_field.is_empty()
        || related_field == ID_COLUMN
        || !names_fields_under(selected, field)
        || selected.contains(&format!("{field}{RELATION_FIELD_SEPARATOR}{related_field}"))
}

/// Whether the fields a step passes on name a field under `field`: "monitor.name" under
/// "monitor". `{"monitor": true}` names none, which for a related record reads its ID alone
/// (`namesNoFieldsUnder`).
pub(crate) fn names_fields_under(selected: &BTreeSet<String>, field: &str) -> bool {
    let prefix = format!("{field}{RELATION_FIELD_SEPARATOR}");
    let mut from_there = selected.range(prefix.clone()..);
    from_there.next().is_some_and(|id| id.starts_with(&prefix))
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
/// pass on (`readsFieldNotPassedOn`). Not when its Fields to pass on cannot be read, as nothing
/// can be said.
pub fn reads_field_not_passed_on(
    metadata_id: &str,
    component: &Component,
    arguments: &Map<String, Value>,
    return_value: Option<&ReturnValue>,
    path_past_value: &str,
) -> bool {
    let field = field_path_in_record(return_value, path_past_value).filter(|path| !path.is_empty());
    let selected = || selected_column_ids(metadata_id, component, arguments);
    field.is_some_and(|path| selected().is_some_and(|ids| !is_field_passed_on(&ids, &path)))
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
            Some(BTreeSet::from(
                ["_id", "monitor", "monitor.name", "title"].map(str::to_string)
            ))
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
