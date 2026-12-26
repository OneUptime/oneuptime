//! What a request is refused with that gives something else where an ID belongs (Node's
//! `UUIDColumnFilter`): a sentence that names the field and what it was given, said before the
//! database, or a hook, looks for the record.

use crate::metadata::{find_column, find_relation};
use crate::props::DbError;
use crate::query::{extract_uuid, EXAMPLE_UUID};
use crate::typed_values::refused_value;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};

/// What a query is refused with that compares `column` with `value`, which is no ID.
pub fn invalid_id_in_query(column: &str, value: &Value) -> DbError {
    invalid_id(column, value, "query")
}

/// What a write is refused with that gives `column` the value `value`, which is no ID.
pub(crate) fn invalid_id_in_data(column: &str, value: &Value) -> DbError {
    invalid_id(column, value, "data")
}

fn is_typed_id(value: &Value) -> bool {
    value.get("_type").and_then(Value::as_str) == Some("ObjectID")
}

fn invalid_id(column: &str, value: &Value, place: &str) -> DbError {
    let in_quotes = |text: &str| Value::from(refused_value(text)).to_string();
    let mut example = format!("\"{EXAMPLE_UUID}\"");
    let given = match value {
        Value::String(text) => in_quotes(text),
        _ if is_typed_id(value) => {
            let id = value.get("value").and_then(Value::as_str);
            format!("the ObjectID {}", in_quotes(id.unwrap_or_default()))
        }
        Value::Object(_) | Value::Array(_) => {
            example.push_str(", sent as text or as {\"_type\": \"ObjectID\", \"value\": ");
            example.push_str(&format!("\"{EXAMPLE_UUID}\"}}"));
            let kind = if value.is_array() { "list" } else { "object" };
            format!("the {kind} {}", refused_value(&value.to_string()))
        }
        _ => format!("the value {value}"),
    };
    DbError::BadData(format!(
        "Invalid ID for \"{column}\" in the {place}: {given}. An ID is a UUID, such as {example}."
    ))
}

/// Whether `value` names no record and means to: it is nothing or an empty text, typed or not. A
/// choice that was never made is stored as an empty typed ID by some pages.
pub(crate) fn is_blank_id(value: &Value) -> bool {
    let id = if is_typed_id(value) {
        value.get("value").unwrap_or(&Value::Null)
    } else {
        value
    };
    id.is_null() || id.as_str() == Some("")
}

/// Whether `value` names a record, or means to, by what is no ID.
fn is_no_id(value: &Value) -> bool {
    !is_blank_id(value) && extract_uuid(value).is_err()
}

/// What a relation names `record` by that is no ID: the record is given as its ID, or as itself.
fn no_id_of(record: &Value) -> Option<&Value> {
    match record {
        Value::Object(fields) if !is_typed_id(record) => ["_id", "id"]
            .iter()
            .filter_map(|key| fields.get(*key))
            .find(|id| is_no_id(id)),
        Value::String(_) | Value::Object(_) => Some(record).filter(|id| is_no_id(id)),
        _ => None,
    }
}

/// Refuses a write that names a record by what is no ID, in an ID column or through a relation
/// (Node's `refuseUnstorableIdValues`). The columns `not_to_be_set`, which nobody may set, are
/// refused in words of their own.
pub(crate) fn refuse_values_that_are_no_id(
    table: &PgTableDescriptor,
    data: &Map<String, Value>,
    not_to_be_set: &[String],
) -> Result<(), DbError> {
    for (name, value) in data {
        if not_to_be_set.contains(name) {
            continue;
        }
        let is_id_column = name != "_id"
            && find_column(table, name)
                .is_some_and(|column| column.column_type == Some("Object ID"));
        let refused = if is_id_column {
            Some(value).filter(|id| is_no_id(id))
        } else if find_relation(table, name).is_some() {
            match value {
                Value::Array(records) => records.iter().find_map(no_id_of),
                record => no_id_of(record),
            }
        } else {
            None
        };
        if let Some(refused) = refused {
            return Err(invalid_id_in_data(name, refused));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use serde_json::json;

    const ID: &str = "11111111-1111-4111-8111-111111111111";
    const AN_ID_IS: &str = "An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\"";

    /// What a write of `sent` to `table` is refused with, and nothing when it is not.
    fn refusal(table: &str, sent: Value) -> Result<String, String> {
        let table = find_table(table).ok_or_else(|| format!("no {table}"))?;
        let data = sent.as_object().cloned().ok_or("an object")?;
        let not_to_be_set = ["incomingEmailSecretKey".to_string()];
        Ok(
            match refuse_values_that_are_no_id(table, &data, &not_to_be_set) {
                Ok(()) => String::new(),
                Err(refusal) => refusal.to_string(),
            },
        )
    }

    /// Node's `UUIDColumnFilter.normalizeWrittenValue`: the field and what it was given.
    #[test]
    fn what_is_no_id_is_refused_with_the_name_of_its_field() -> Result<(), String> {
        let long = "x".repeat(200);
        let cut = format!("\"{}…\"", "x".repeat(80));
        for (sent, given) in [
            (json!("nope"), "\"nope\"".to_string()),
            (json!("say \"hi\""), "\"say \\\"hi\\\"\"".to_string()),
            (json!(long), cut),
            (
                json!({ "_type": "ObjectID", "value": "nope" }),
                "the ObjectID \"nope\"".to_string(),
            ),
            (json!(1), "the value 1".to_string()),
            (json!(true), "the value true".to_string()),
        ] {
            assert_eq!(
                refusal("Incident", json!({ "incidentSeverityId": sent }))?,
                format!("Invalid ID for \"incidentSeverityId\" in the data: {given}. {AN_ID_IS}.")
            );
        }
        let as_sent = "sent as text or as {\"_type\": \"ObjectID\", \"value\": \"550e8400-e29b-41d4-a716-446655440000\"}";
        for (sent, given) in [
            (
                json!({ "id": ID }),
                format!("the object {{\"id\":\"{ID}\"}}"),
            ),
            (json!([ID]), format!("the list [\"{ID}\"]")),
        ] {
            assert_eq!(
                refusal("Incident", json!({ "incidentSeverityId": sent }))?,
                format!(
                    "Invalid ID for \"incidentSeverityId\" in the data: {given}. {AN_ID_IS}, {as_sent}."
                )
            );
        }
        Ok(())
    }

    #[test]
    fn a_related_record_is_named_by_its_id_or_as_itself() -> Result<(), String> {
        let typed = json!({ "_type": "ObjectID", "value": ID });
        let blank = json!({ "_type": "ObjectID", "value": "" });
        for named in [
            json!({ "incidentSeverityId": ID, "projectId": typed }),
            json!({ "incidentSeverityId": null, "incidentSeverity": null, "monitors": [] }),
            json!({ "incidentSeverityId": "", "incidentSeverity": "" }),
            json!({ "incidentSeverityId": blank, "incidentSeverity": blank }),
            json!({ "incidentSeverity": { "_id": ID, "name": "nope" } }),
            json!({ "monitors": [ID, typed, { "_id": ID }, { "id": typed }, { "name": "nope" }] }),
            json!({ "title": "nope", "_id": "nope", "noSuchField": "nope" }),
        ] {
            assert_eq!(refusal("Incident", named.clone())?, "", "{named}");
        }
        let secret = json!({ "incomingEmailSecretKey": "nope" });
        assert_eq!(refusal("Workflow", secret)?, "");
        for (named, field) in [
            (json!({ "incidentSeverity": "nope" }), "incidentSeverity"),
            (
                json!({ "incidentSeverity": { "_id": "nope" } }),
                "incidentSeverity",
            ),
            (json!({ "monitors": [ID, "nope"] }), "monitors"),
            (
                json!({ "monitors": [{ "_id": ID }, { "id": "nope" }] }),
                "monitors",
            ),
        ] {
            assert_eq!(
                refusal("Incident", named)?,
                format!("Invalid ID for \"{field}\" in the data: \"nope\". {AN_ID_IS}.")
            );
        }
        Ok(())
    }
}
