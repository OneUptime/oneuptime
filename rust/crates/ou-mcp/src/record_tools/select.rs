//! What a read of records asks the API for (Node's `SelectFieldGenerator.ts`): the fields its
//! call names, or all that are neither large nor secret, each state, status and severity with
//! what it is called.

use crate::tool_inputs::asked_select;
use ou_db_pg::{effective_column_permissions, effective_relation_permissions, DatabaseRequestType};
use ou_schema_ir::{PgColumnDescriptor, PgRelationDescriptor, PgTableDescriptor};
use serde_json::{json, Map, Value};

/// The fields of a related record that say what it is: its name, and of a state or a status what
/// a question about it turns on (`NAMING_FIELDS_OF_RELATED_TABLES`). The API answers a relation
/// asked for as `true` with the record's ID alone, which tells an agent nothing.
const NAMING_FIELDS: [(&str, &[&str]); 7] = [
    ("IncidentState", &["name", "isResolvedState"]),
    ("IncidentSeverity", &["name"]),
    ("AlertState", &["name", "isResolvedState"]),
    ("AlertSeverity", &["name"]),
    (
        "MonitorStatus",
        &["name", "isOperationalState", "isOfflineState"],
    ),
    (
        "ScheduledMaintenanceState",
        &["name", "isOngoingState", "isEndedState", "isResolvedState"],
    ),
    ("IncidentPostmortemStatus", &["name", "isCompletedStatus"]),
];

/// Whether many values of `column` are far larger than all the rest of the record. A host's
/// addresses are short, and what a custom field may be set to is what its definition is read for.
pub(crate) fn is_large(table: &PgTableDescriptor, column: &PgColumnDescriptor) -> bool {
    matches!(column.column_type, Some("JSON" | "Very Long Text" | "HTML"))
        && (table.table_name, column.name) != ("Host", "hostIpAddresses")
        && column.name != "dropdownOptions"
}

/// Whether a read answers `column` only to a call that names it: it is large, or its model keeps
/// it secret. What a tool answers stays in the agent's conversation.
fn is_left_out_unless_named(table: &PgTableDescriptor, column: &PgColumnDescriptor) -> bool {
    is_large(table, column) || column.is_kept_secret()
}

/// Whether anybody but the person a record belongs to may read a field with these readers.
fn is_open_to(readers: &[&str]) -> bool {
    !readers.is_empty() && readers != ["CurrentUser"]
}

/// Whether a read may answer `column` of the project's records.
pub(super) fn is_readable(table: &PgTableDescriptor, column: &PgColumnDescriptor) -> bool {
    let read = DatabaseRequestType::Read;
    is_open_to(&effective_column_permissions(table, column, read))
}

/// Whether a read may answer `relation` of the project's records.
pub(super) fn is_readable_relation(
    table: &PgTableDescriptor,
    relation: &PgRelationDescriptor,
) -> bool {
    let read = DatabaseRequestType::Read;
    is_open_to(&effective_relation_permissions(table, relation, read))
}

/// The fields `relation` of `table` comes back with beside its record's ID, when it is one of
/// [`NAMING_FIELDS`]' and may be read with the record it belongs to.
pub(crate) fn naming_fields(
    table: &PgTableDescriptor,
    relation: &PgRelationDescriptor,
) -> Option<&'static [&'static str]> {
    let target = relation.target_table;
    let (_, fields) = NAMING_FIELDS.iter().find(|(named, _)| *named == target)?;
    is_readable_relation(table, relation).then_some(*fields)
}

/// How a relation is asked for so that its record says what it is.
fn with_its_name(table: &PgTableDescriptor, relation: &PgRelationDescriptor) -> Option<Value> {
    let fields = naming_fields(table, relation)?;
    let asked = |field: &&str| ((*field).to_string(), json!(true));
    Some(fields.iter().map(asked).collect())
}

/// What a read answers of a record of `table` when its call does not say: every field but the
/// large and the secret ones.
fn default_select(table: &PgTableDescriptor) -> Map<String, Value> {
    let columns = table
        .columns()
        .iter()
        .filter(|column| is_readable(table, column) && !is_left_out_unless_named(table, column))
        .map(|column| (column.name.to_string(), json!(true)));
    let relations = table
        .relations()
        .iter()
        .filter(|relation| is_readable_relation(table, relation))
        .map(|relation| {
            let asked = with_its_name(table, relation).unwrap_or(Value::Bool(true));
            (relation.property_name.to_string(), asked)
        });
    columns.chain(relations).collect()
}

/// The `select` a read of `table` sends (`resolveSelect`): the fields the call names, or
/// [`default_select`]. A state, a status or a severity the call names, or whose ID it names,
/// comes with what it is called; one it names fields of is read as it was written.
pub(super) fn select_of(table: &PgTableDescriptor, asked: Option<&Value>) -> Map<String, Value> {
    let Some(asked) = asked_select(asked) else {
        return default_select(table);
    };
    let is_asked = |field: &str| asked.get(field) == Some(&Value::Bool(true));
    let mut select = asked.clone();
    for relation in table.relations() {
        let name = relation.property_name;
        let by_its_id =
            !asked.contains_key(name) && relation.many_to_one_relation_column.is_some_and(is_asked);
        if is_asked(name) || by_its_id {
            if let Some(named) = with_its_name(table, relation) {
                select.insert(name.to_string(), named);
            }
        }
    }
    select
}

/// The `select` of a tool that reads records of `table`.
pub(super) fn select_property(table: &PgTableDescriptor) -> Value {
    let left_out: Vec<&str> = table
        .field_order()
        .iter()
        .filter_map(|name| table.find_column(name))
        .filter(|column| is_readable(table, column) && is_left_out_unless_named(table, column))
        .map(|column| column.name)
        .collect();
    let description = match left_out.is_empty() {
        true => "Omit for all.".to_string(),
        false => format!("Omit for all but {}.", left_out.join(", ")),
    };
    json!({ "type": "array", "items": { "type": "string" }, "description": description })
}
