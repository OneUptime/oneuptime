//! The IDs of a write as the database stores them, and what a request is refused with that gives
//! something else where an ID belongs (Node's `UUIDColumnFilter`): a sentence that names the field
//! and what it was given, said before the database, or a hook, looks for the record.
//!
//! PostgreSQL reads an ID however it is written: in capitals, without its hyphens, in braces, after
//! `urn:uuid:`. A check that reads fewer spellings than it lets through the very record it guards,
//! so every ID a write names a record by is made the one text that is stored before anything reads
//! the write ([`make_ids_one_text`]).

use crate::metadata::{find_column, find_relation};
use crate::props::DbError;
use crate::query::values::holds_more_than_its_value;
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

/// Whether `value` is an ID as the wire writes one, `{"_type": "ObjectID", "value": ...}`.
pub(crate) fn is_typed_id(value: &Value) -> bool {
    value.get("_type").and_then(Value::as_str) == Some("ObjectID")
}

/// Whether `value` is a typed ID that holds more than the ID.
fn is_id_with_more(value: &Value) -> bool {
    is_typed_id(value) && value.as_object().is_some_and(holds_more_than_its_value)
}

fn invalid_id(column: &str, value: &Value, place: &str) -> DbError {
    let in_quotes = |text: &str| Value::from(refused_value(text)).to_string();
    let mut example = format!("\"{EXAMPLE_UUID}\"");
    let both_forms =
        format!(", sent as text or as {{\"_type\": \"ObjectID\", \"value\": \"{EXAMPLE_UUID}\"}}");
    let given = match value {
        Value::String(text) => in_quotes(text),
        _ if is_typed_id(value) => {
            let id = value.get("value").and_then(Value::as_str);
            let id = in_quotes(id.unwrap_or_default());
            if is_id_with_more(value) {
                example.push_str(&both_forms);
                format!("the ObjectID {id}, which holds more than its value")
            } else {
                format!("the ObjectID {id}")
            }
        }
        Value::Object(_) | Value::Array(_) => {
            example.push_str(&both_forms);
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

/// Makes `id`, which `field` names a record by, the text it is stored as. Nothing, and what is no
/// ID, stays for [`refuse_values_that_are_no_id`]; an ID that holds another besides is refused.
fn make_id_one_text(field: &str, id: &mut Value) -> Result<(), DbError> {
    if is_id_with_more(id) {
        return Err(invalid_id_in_data(field, id));
    }
    if let Ok(read) = extract_uuid(id) {
        *id = Value::String(read.to_string());
    }
    Ok(())
}

/// Makes what `field` names `record` by the text its ID is stored as: the record is given as its
/// ID, or as itself, which names it by its `_id`, or else by its `id`. Of the two one is left, for
/// one reader and another to read the same.
fn make_record_one_text(field: &str, record: &mut Value) -> Result<(), DbError> {
    if is_typed_id(record) {
        return make_id_one_text(field, record);
    }
    let Value::Object(fields) = record else {
        return make_id_one_text(field, record);
    };
    for key in ["_id", "id"] {
        if let Some(id) = fields.get_mut(key) {
            make_id_one_text(field, id)?;
        }
    }
    if fields.contains_key("id") && no_id_in(fields).is_none() {
        let other = fields.remove("id").unwrap_or_default();
        if fields.get("_id").is_none_or(is_blank_id) {
            fields.insert("_id".to_string(), other);
        }
    }
    Ok(())
}

/// Makes every ID a write names a record by, its own among them, the one text it is stored as, in
/// ID columns and through relations, and refuses one that holds more than the ID. Every check and
/// hook after this reads the record the write is for, and the row holds the same one. What is no
/// ID stays, for [`refuse_values_that_are_no_id`]; an ID in a settings object does too, which the
/// checks of that object read.
pub(crate) fn make_ids_one_text(
    table: &PgTableDescriptor,
    data: &mut Map<String, Value>,
) -> Result<(), DbError> {
    for (name, value) in data.iter_mut() {
        if find_column(table, name).is_some_and(|column| column.sql_type == "uuid") {
            make_id_one_text(name, value)?;
        } else if find_relation(table, name).is_some() {
            match value {
                Value::Array(records) => {
                    for record in records {
                        make_record_one_text(name, record)?;
                    }
                }
                record => make_record_one_text(name, record)?,
            }
        }
    }
    Ok(())
}

/// The first of the two IDs a record may be named by, as itself, that is no ID.
fn no_id_in(fields: &Map<String, Value>) -> Option<&Value> {
    ["_id", "id"]
        .iter()
        .filter_map(|key| fields.get(*key))
        .find(|id| is_no_id(id))
}

/// What a relation names `record` by that is no ID: the record is given as its ID, or as itself.
fn no_id_of(record: &Value) -> Option<&Value> {
    match record {
        Value::Object(fields) if !is_typed_id(record) => no_id_in(fields),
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

    /// `sent` as the checks of a write to `table` read it, or what it is refused with.
    fn read_as_stored(table: &str, sent: Value) -> Result<Result<Value, String>, String> {
        let table = find_table(table).ok_or_else(|| format!("no {table}"))?;
        let mut data = sent.as_object().cloned().ok_or("an object")?;
        let read = make_ids_one_text(table, &mut data);
        Ok(read
            .map(|()| Value::Object(data))
            .map_err(|refusal| refusal.to_string()))
    }

    #[test]
    fn every_id_of_a_write_is_the_one_text_that_is_stored() -> Result<(), String> {
        let id = "abcdef00-1111-4111-8111-00000000000a";
        for written in ou_testkit::spellings_of_an_id(id) {
            let typed = json!({ "_type": "ObjectID", "value": written });
            let sent = json!({
                "_id": written,
                "title": written,
                "incidentSeverityId": typed,
                "currentIncidentState": { "id": written, "name": "Created" },
                "incidentSeverity": written,
                "monitors": [written, typed, { "_id": typed }, { "_id": "", "id": typed }],
            });
            let stored = json!({
                "_id": id,
                "title": written,
                "incidentSeverityId": id,
                "currentIncidentState": { "name": "Created", "_id": id },
                "incidentSeverity": id,
                "monitors": [id, id, { "_id": id }, { "_id": id }],
            });
            assert_eq!(read_as_stored("Incident", sent)?, Ok(stored), "{written}");
        }
        // Nothing, and what is no ID, are for the checks that come next.
        let blank = json!({ "_type": "ObjectID", "value": "" });
        for sent in [
            json!({ "incidentSeverityId": null, "incidentSeverity": "", "monitors": [] }),
            json!({ "incidentSeverityId": blank, "monitors": [blank, null, { "name": "nope" }] }),
            json!({ "incidentSeverityId": "nope", "incidentSeverity": { "_id": ID, "id": 7 } }),
            json!({ "monitors": "nope", "noSuchField": ID.to_uppercase() }),
        ] {
            assert_eq!(read_as_stored("Incident", sent.clone())?, Ok(sent));
        }
        Ok(())
    }

    #[test]
    fn a_typed_id_holds_its_value_and_nothing_else() -> Result<(), String> {
        let other = "22222222-2222-4222-8222-222222222222";
        for value in [ID, "", "nope"] {
            for beside in ["_id", "id", "name"] {
                let id = json!({ "_type": "ObjectID", "value": value, beside: other });
                for (field, sent) in [
                    ("incidentSeverityId", id.clone()),
                    ("incidentSeverity", id.clone()),
                    ("incidentSeverity", json!({ "_id": id })),
                    ("monitors", json!([ID, id])),
                    ("monitors", json!([{ "id": id }])),
                ] {
                    assert_eq!(
                        read_as_stored("Incident", json!({ field: sent }))?,
                        Err(format!(
                            "Invalid ID for \"{field}\" in the data: the ObjectID \"{value}\", which holds more than its value. {AN_ID_IS}, sent as text or as {{\"_type\": \"ObjectID\", \"value\": \"550e8400-e29b-41d4-a716-446655440000\"}}."
                        )),
                        "{beside}"
                    );
                }
            }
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
