//! The fields a create or an update of a record takes, as JSON Schema (Node's `ModelSchema` and
//! `SchemaConverter.ts`).

use super::select::{is_readable, is_readable_relation};
use ou_db_pg::{effective_column_permissions, effective_relation_permissions, DatabaseRequestType};
use ou_schema_ir::{
    is_after_create_column_kept_from_updates, PgColumnDescriptor, PgRelationDescriptor,
    PgTableDescriptor,
};
use serde_json::{json, Map, Value};

/// The arguments a tool takes: what each is, and which it cannot do without.
pub(super) struct Fields {
    pub properties: Map<String, Value>,
    pub required: Vec<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Write {
    Create,
    Update,
}

impl Write {
    fn operation(self) -> DatabaseRequestType {
        match self {
            Self::Create => DatabaseRequestType::Create,
            Self::Update => DatabaseRequestType::Update,
        }
    }
}

/// The fields a `write` of a record of `table` takes. Only those a create cannot leave out say
/// what they mean.
pub(super) fn fields_of(table: &PgTableDescriptor, write: Write) -> Fields {
    let mut fields = Fields {
        properties: Map::new(),
        required: Vec::new(),
    };
    for name in table.field_order() {
        let described = match table.find_column(name) {
            Some(column) => takes_column(table, column, write).then(|| {
                (
                    column_schema(column),
                    column_words(column),
                    is_needed(column),
                )
            }),
            None => table
                .relations()
                .iter()
                .find(|relation| relation.property_name == *name)
                .filter(|relation| takes_relation(table, relation, write))
                .map(|relation| (list_schema(), relation_words(relation), relation.required)),
        };
        let Some((mut schema, words, is_needed)) = described else {
            continue;
        };
        if write == Write::Create && is_needed {
            schema["description"] = json!(as_sentence(words));
            fields.required.push(name);
        }
        fields.properties.insert((*name).to_string(), schema);
    }
    fields
}

/// What the tools of a kind of record do with one of its fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    /// A read may answer it.
    Read,
    /// A create or an update takes it, and nobody may read it.
    OnlyWritten,
    None,
}

impl Access {
    fn of(is_readable: bool, takes: impl Fn(Write) -> bool) -> Self {
        match (is_readable, takes(Write::Create) || takes(Write::Update)) {
            (true, _) => Self::Read,
            (false, true) => Self::OnlyWritten,
            (false, false) => Self::None,
        }
    }
}

/// What the tools of `table` do with `column`.
pub(crate) fn column_access(table: &PgTableDescriptor, column: &PgColumnDescriptor) -> Access {
    let takes = |write| takes_column(table, column, write);
    Access::of(is_readable(table, column), takes)
}

/// What the tools of `table` do with `relation`.
pub(crate) fn relation_access(
    table: &PgTableDescriptor,
    relation: &PgRelationDescriptor,
) -> Access {
    let takes = |write| takes_relation(table, relation, write);
    Access::of(is_readable_relation(table, relation), takes)
}

/// Whether a `write` takes `column`: somebody may write it.
fn takes_column(table: &PgTableDescriptor, column: &PgColumnDescriptor, write: Write) -> bool {
    let of_every_record = ["createdAt", "updatedAt", "deletedAt", "version"];
    let is_kept = match write {
        Write::Create => column.name == "_id",
        Write::Update => is_after_create_column_kept_from_updates(table.table_name, column),
    };
    !is_kept
        && !of_every_record.contains(&column.name)
        && !column.hide_column_in_documentation
        && !column.is_written_only_by_oneuptime()
        && !effective_column_permissions(table, column, write.operation()).is_empty()
}

/// Whether a `write` takes `relation`. A related record is named by the column that holds its
/// ID; a list of them by the relation.
fn takes_relation(
    table: &PgTableDescriptor,
    relation: &PgRelationDescriptor,
    write: Write,
) -> bool {
    relation.relation_type == "many-to-many"
        && relation.server_owned != Some("always")
        && !effective_relation_permissions(table, relation, write.operation()).is_empty()
}

/// Whether a create cannot leave `column` out. The project comes from the credentials, and a slug
/// is made from the name.
fn is_needed(column: &PgColumnDescriptor) -> bool {
    let is_project = column.column_type == Some("Object ID")
        && column
            .title
            .is_some_and(|title| title.eq_ignore_ascii_case("project id"));
    column.required
        && !column.default_on_create
        && column.column_type != Some("Slug")
        && !is_project
}

fn column_words(column: &PgColumnDescriptor) -> String {
    [column.description, column.title]
        .into_iter()
        .flatten()
        .find(|words| !words.is_empty())
        .map_or_else(|| format!("{} field", column.name), str::to_string)
}

fn relation_words(relation: &PgRelationDescriptor) -> String {
    relation
        .description
        .filter(|words| !words.is_empty())
        .map_or_else(
            || format!("{} field", relation.property_name),
            str::to_string,
        )
}

fn as_sentence(words: String) -> String {
    match words.ends_with(['.', '!', '?']) {
        true => words,
        false => words + ".",
    }
}

/// A value the API takes as plain text and in its envelope, `{ "_type": ..., "value": ... }`.
fn plain_or_in_envelope(type_name: &str) -> Value {
    json!({
        "anyOf": [
            { "type": "string" },
            {
                "type": "object",
                "properties": {
                    "_type": { "type": "string", "enum": [type_name] },
                    "value": { "type": "string" }
                },
                "required": ["_type", "value"]
            }
        ]
    })
}

fn column_schema(column: &PgColumnDescriptor) -> Value {
    let json_type = match column.column_type.unwrap_or_default() {
        "Date" => return plain_or_in_envelope("DateTime"),
        "Color" => return plain_or_in_envelope("Color"),
        "Monitor Steps" => {
            return json!({
                "type": "object",
                "properties": {
                    "_type": { "type": "string", "enum": ["MonitorSteps"] },
                    "value": { "type": "object" }
                },
                "required": ["_type", "value"]
            })
        }
        "Boolean" => "boolean",
        "Small Number" | "Small Positive Number" => "integer",
        "Number" | "Positive Number" | "Big Number" | "Big Positive Number" => "number",
        "JSON" => "object",
        _ => "string",
    };
    let mut schema = json!({ "type": json_type });
    if column.column_type == Some("Object ID") {
        schema["format"] = json!("uuid");
    } else if column.is_shown_like_a_password() {
        schema["format"] = json!("password");
    }
    let values = column.values_it_takes();
    if !values.is_empty() {
        schema["enum"] = json!(values);
    }
    let default = column.documented_default.map(serde_json::from_str::<Value>);
    if let Some(Ok(default)) = default {
        schema["default"] = default;
    }
    schema
}

/// A list of related records, each by its ID.
fn list_schema() -> Value {
    json!({
        "type": "array",
        "items": { "type": "object", "properties": { "id": { "type": "string" } } }
    })
}
