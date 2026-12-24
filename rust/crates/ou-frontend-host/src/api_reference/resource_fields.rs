//! The fields of a resource, as its page and the examples have them: what the schema says of
//! each, who may write and read it, and whether a create has to send it.

use super::catalog::{ReferenceResource, ResourceTable};
use ou_db_pg::{effective_column_permissions, effective_relation_permissions, DatabaseRequestType};
use ou_schema_ir::{
    is_after_create_column_kept_from_updates, pg_fields_required_on_create, ChColumnDescriptor,
    ChTableDescriptor, PgColumnDescriptor, PgRelationDescriptor, PgTableDescriptor,
};
use serde_json::Value;

/// What the database keeps for itself in every table of records.
const NEVER_LISTED: [&str; 2] = ["deletedAt", "version"];

/// What a field is read from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum FieldSource {
    /// A column of a record.
    Column(&'static PgColumnDescriptor),
    /// The other records a record names.
    Relation(&'static PgRelationDescriptor),
    /// A column of a telemetry row.
    Telemetry(&'static ChColumnDescriptor),
}

/// A field of a resource.
#[derive(Debug, Clone, PartialEq)]
pub struct ReferenceField {
    /// Its name in a request and in an answer.
    pub name: &'static str,
    /// Its type as the schema names it: `Long Text`, `Entity` for another record, `Entity Array`
    /// for a list of them.
    pub kind: &'static str,
    /// What it holds: its title, where the schema says no more.
    pub description: &'static str,
    /// The table of the records it names, if it names any.
    pub related_table: Option<&'static str>,
    /// Whether a create has to send it.
    pub is_required: bool,
    /// Whether only OneUptime writes it.
    pub is_read_only: bool,
    /// What a create that leaves it out stores, if the schema tells.
    pub default: Option<String>,
    /// The permissions that let a create send it.
    pub create: Vec<&'static str>,
    /// The permissions that let a read select it.
    pub read: Vec<&'static str>,
    /// The permissions that let an update send it.
    pub update: Vec<&'static str>,
    pub(super) source: FieldSource,
}

/// The default a page shows: a list or an object is none a line has room for.
fn shown_default(json: Option<&str>) -> Option<String> {
    match serde_json::from_str(json?).ok()? {
        Value::String(text) if text.is_empty() => Some("\"\"".to_string()),
        Value::String(text) => Some(text),
        plain @ (Value::Number(_) | Value::Bool(_)) => Some(plain.to_string()),
        _ => None,
    }
}

/// Who may create, read and update.
type WhoMay = [Vec<&'static str>; 3];

const OPERATIONS: [DatabaseRequestType; 3] = [
    DatabaseRequestType::Create,
    DatabaseRequestType::Read,
    DatabaseRequestType::Update,
];

/// Who may send what the API takes of a field: nobody what only OneUptime writes.
fn kept_to(who_may: WhoMay, is_read_only: bool, is_kept_from_updates: bool) -> WhoMay {
    let [create, read, update] = who_may;
    let unless = |refused: bool, permissions| if refused { Vec::new() } else { permissions };
    [
        unless(is_read_only, create),
        read,
        unless(is_read_only || is_kept_from_updates, update),
    ]
}

fn column_field(
    table: &'static PgTableDescriptor,
    column: &'static PgColumnDescriptor,
) -> Option<ReferenceField> {
    let who_may =
        OPERATIONS.map(|operation| effective_column_permissions(table, column, operation));
    if column.hide_column_in_documentation || who_may.iter().all(Vec::is_empty) {
        return None;
    }
    let is_read_only = column.is_written_only_by_oneuptime();
    let is_kept = is_after_create_column_kept_from_updates(table.table_name, column);
    let [create, read, update] = kept_to(who_may, is_read_only, is_kept);
    Some(ReferenceField {
        name: column.name,
        kind: column.column_type.unwrap_or(column.sql_type),
        description: column.description.or(column.title).unwrap_or_default(),
        related_table: None,
        is_required: false,
        is_read_only,
        default: shown_default(column.documented_default),
        create,
        read,
        update,
        source: FieldSource::Column(column),
    })
}

/// The column that holds the ID of the one record `relation` names.
fn id_column(
    table: &PgTableDescriptor,
    relation: &PgRelationDescriptor,
) -> Option<&'static PgColumnDescriptor> {
    let column = relation
        .join_column
        .or(relation.many_to_one_relation_column);
    table.find_column(column?)
}

/// The other records a record names. One of them is written with its ID, so what holds of the ID's
/// column holds of it: who else would say that nobody may set it?
fn relation_field(
    table: &'static PgTableDescriptor,
    relation: &'static PgRelationDescriptor,
) -> Option<ReferenceField> {
    let who_may =
        OPERATIONS.map(|operation| effective_relation_permissions(table, relation, operation));
    let id = id_column(table, relation);
    if id.is_some_and(|id| id.hide_column_in_documentation) || who_may.iter().all(Vec::is_empty) {
        return None;
    }
    let is_read_only = relation.read_only
        || relation.server_owned == Some("always")
        || id.is_some_and(PgColumnDescriptor::is_written_only_by_oneuptime);
    let is_kept =
        id.is_some_and(|id| is_after_create_column_kept_from_updates(table.table_name, id));
    let [create, read, update] = kept_to(who_may, is_read_only, is_kept);
    Some(ReferenceField {
        name: relation.property_name,
        kind: match relation.relation_type {
            "many-to-one" => "Entity",
            _ => "Entity Array",
        },
        description: relation.description.or(relation.title).unwrap_or_default(),
        related_table: Some(relation.target_table),
        is_required: false,
        is_read_only,
        default: None,
        create,
        read,
        update,
        source: FieldSource::Relation(relation),
    })
}

fn record_fields(table: &'static PgTableDescriptor) -> Vec<ReferenceField> {
    let required = pg_fields_required_on_create(table);
    let names = table.field_order().iter();
    let names = names.filter(|name| !NEVER_LISTED.contains(name));
    names
        .filter_map(|name| {
            let relations = || table.relations().iter();
            let mut field = match table.find_column(name) {
                Some(column) => column_field(table, column),
                None => relation_field(table, relations().find(|one| one.property_name == *name)?),
            }?;
            field.is_required = required.contains(&field.name);
            Some(field)
        })
        .collect()
}

fn telemetry_field(
    table: &'static ChTableDescriptor,
    column: &'static ChColumnDescriptor,
) -> Option<ReferenceField> {
    let create = column.create_permissions().to_vec();
    // A row's ID and the time it came in name no permission of their own: whoever may read the
    // table may read them.
    let is_of_every_row = matches!(column.key, "_id" | "createdAt");
    let read = match column.read_permissions() {
        [] if is_of_every_row => table.read_permissions().to_vec(),
        permissions => permissions.to_vec(),
    };
    let update = column.update_permissions().to_vec();
    if create.is_empty() && read.is_empty() && update.is_empty() {
        return None;
    }
    // The project is the caller's own, and what the schema or the database fills in need not be
    // sent.
    let is_filled_in = column.is_tenant_id
        || column.documented_default.is_some()
        || column.default_expression.is_some();
    let can_be_created = !table.create_permissions().is_empty() && !create.is_empty();
    Some(ReferenceField {
        name: column.key,
        kind: column.column_type,
        description: column.description.or(column.title).unwrap_or_default(),
        related_table: None,
        is_required: column.required && can_be_created && !is_filled_in,
        is_read_only: create.is_empty() && update.is_empty(),
        default: shown_default(column.documented_default),
        create,
        read,
        update,
        source: FieldSource::Telemetry(column),
    })
}

impl ReferenceResource {
    /// Its fields, in the order its model has them.
    pub fn fields(&self) -> Vec<ReferenceField> {
        match self.table {
            ResourceTable::Records(table) => record_fields(table),
            ResourceTable::Telemetry(table) => {
                let columns = table.column_order().iter();
                let columns = columns.filter_map(|name| table.find_column(name));
                columns
                    .filter_map(|column| telemetry_field(table, column))
                    .collect()
            }
        }
    }
}
