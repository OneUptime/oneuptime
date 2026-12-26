//! What a read answers of a record when the call does not say (Node's `SelectFieldGenerator.ts`).

use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use serde_json::{json, Value};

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

/// The columns of `table` a read may name, in the order the model declares them.
fn open_columns(
    table: &PgTableDescriptor,
) -> impl Iterator<Item = &'static PgColumnDescriptor> + '_ {
    table
        .field_order()
        .iter()
        .filter_map(|name| table.find_column(name))
        .filter(|column| is_open(column.declared_read_permissions()))
}

/// The `select` of a tool that reads records of `table`.
pub(super) fn select_property(table: &PgTableDescriptor) -> Value {
    let large: Vec<&str> = open_columns(table)
        .filter(|column| is_large(table, column))
        .map(|column| column.name)
        .collect();
    let description = match large.is_empty() {
        true => "Omit for all.".to_string(),
        false => format!("Omit for all but {}.", large.join(", ")),
    };
    json!({ "type": "array", "items": { "type": "string" }, "description": description })
}
