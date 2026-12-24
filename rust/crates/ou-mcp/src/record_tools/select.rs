//! What a read of records asks the API for (Node's `SelectFieldGenerator.ts`): the fields its
//! call names, or all that are not large, each state, status and severity with what it is called.

use crate::tool_inputs::asked_select;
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

/// Whether `column` is left out unless a call asks for it: many of its values are far larger
/// than all the rest of the record. A host's addresses are short, and what a custom field may be
/// set to is what its definition is read for.
fn is_large(table: &PgTableDescriptor, column: &PgColumnDescriptor) -> bool {
    matches!(column.column_type, Some("JSON" | "Very Long Text" | "HTML"))
        && (table.table_name, column.name) != ("Host", "hostIpAddresses")
        && column.name != "dropdownOptions"
}

/// Whether anybody who reads the project's records may read a field with these permissions: one
/// whose model says nothing about it is read with the record.
fn is_open(read_permissions: Option<&[&str]>) -> bool {
    read_permissions.is_none_or(|readers| !readers.is_empty() && readers != ["CurrentUser"])
}

/// How a relation is asked for so that its record says what it is, when it is one of
/// [`NAMING_FIELDS`]' and may be read with the record it belongs to.
fn with_its_name(relation: &PgRelationDescriptor) -> Option<Value> {
    let (_, fields) = NAMING_FIELDS
        .iter()
        .find(|(table, _)| *table == relation.target_table)?;
    is_open(relation.declared_read_permissions()).then(|| {
        fields
            .iter()
            .map(|field| ((*field).to_string(), json!(true)))
            .collect()
    })
}

/// What a read answers of a record of `table` when its call does not say: every field that is
/// not large.
fn default_select(table: &PgTableDescriptor) -> Map<String, Value> {
    let columns = table
        .columns()
        .iter()
        .filter(|column| is_open(column.declared_read_permissions()) && !is_large(table, column))
        .map(|column| (column.name.to_string(), json!(true)));
    let relations = table
        .relations()
        .iter()
        .filter(|relation| is_open(relation.declared_read_permissions()))
        .map(|relation| {
            let asked = with_its_name(relation).unwrap_or(Value::Bool(true));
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
            if let Some(named) = with_its_name(relation) {
                select.insert(name.to_string(), named);
            }
        }
    }
    select
}

/// The `select` of a tool that reads records of `table`.
pub(super) fn select_property(table: &PgTableDescriptor) -> Value {
    let large: Vec<&str> = table
        .field_order()
        .iter()
        .filter_map(|name| table.find_column(name))
        .filter(|column| is_open(column.declared_read_permissions()) && is_large(table, column))
        .map(|column| column.name)
        .collect();
    let description = match large.is_empty() {
        true => "Omit for all.".to_string(),
        false => format!("Omit for all but {}.", large.join(", ")),
    };
    json!({ "type": "array", "items": { "type": "string" }, "description": description })
}
