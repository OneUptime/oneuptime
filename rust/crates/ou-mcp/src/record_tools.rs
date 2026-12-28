//! The tools of a kind of record: one each to create, get, list, update, delete and count its
//! records, described as Node's `ToolGenerator.ts` described them.
//!
//! Every client loads the list of tools whole before anything is asked, so a tool says little:
//! how a filter and a sort are written, and what the fields mean that a call cannot leave out.
//! `oneuptime_describe_resource` tells the rest of one kind when it is asked.

mod fields;
mod run;
mod select;

pub(crate) use fields::{column_access, relation_access, Access};
pub(crate) use run::RecordRequest;
pub(crate) use select::{is_large, naming_fields};

use crate::catalog::{
    takes_owners_on_create, tool_name_form, McpOperation, McpToolAccess, McpToolDescriptor,
    ToolAnnotations, LIST_DEFAULT_LIMIT, LIST_MAX_LIMIT, OWNER_TEAMS_ON_CREATE_KEY,
    OWNER_USERS_ON_CREATE_KEY,
};
use crate::telemetry_tools::{query_property, SORT_DIRECTIONS};
use fields::{fields_of, Fields, Write};
use ou_schema_ir::{api_plural_name, api_singular_name, PgTableDescriptor};
use serde_json::{json, Map, Value};

/// The kinds shown on a status page and sent to its subscribers, so that a write reaches people
/// outside the project (`PUBLISHED_TABLE_NAMES`).
const PUBLISHED_TABLES: [&str; 7] = [
    "StatusPage",
    "StatusPageAnnouncement",
    "Incident",
    "IncidentStateTimeline",
    "IncidentPublicNote",
    "ScheduledMaintenance",
    "ScheduledMaintenanceStateTimeline",
];

/// The kinds that send OneUptime to an address outside it: making or changing one does, deleting
/// one does not (`OUTSIDE_ADDRESS_TABLE_NAMES`).
const OUTSIDE_ADDRESS_TABLES: [&str; 3] = ["Monitor", "DataStore", "DataBiConnection"];

const FIELDS_HINT: &str = "Fields: oneuptime_describe_resource.";

/// The tools of `table`, in the order they are listed. There is none to create or delete a
/// record nobody may create or delete, and none to update one that has no field to change.
pub(crate) fn record_tools_of(table: &PgTableDescriptor) -> Vec<McpToolDescriptor> {
    let (one, many) = (table.singular_name, table.plural_name);
    let is_published = PUBLISHED_TABLES.contains(&table.table_name);
    let reaches_outside = is_published || OUTSIDE_ADDRESS_TABLES.contains(&table.table_name);
    let mut tools = Vec::with_capacity(6);

    let mut create = fields_of(table, Write::Create);
    if takes_owners_on_create(table.table_name) {
        for key in [OWNER_USERS_ON_CREATE_KEY, OWNER_TEAMS_ON_CREATE_KEY] {
            let ids = json!({ "type": "array", "items": { "type": "string" } });
            create.properties.insert(key.to_string(), ids);
        }
    }
    if !table.create_permissions().is_empty() {
        tools.push(record_tool(
            table,
            McpOperation::Create,
            ToolAnnotations::writes(format!("Create {one}"), false, reaches_outside),
            format!("Create a {one}. projectId comes from your credentials. {FIELDS_HINT}"),
            create,
        ));
    }
    tools.push(record_tool(
        table,
        McpOperation::Read,
        ToolAnnotations::reads(format!("Get {one}")),
        format!("Get one {one} by ID."),
        by_id([("select".to_string(), select::select_property(table))]),
    ));
    tools.push(record_tool(
        table,
        McpOperation::List,
        ToolAnnotations::reads(format!("List {many}")),
        format!("List {many}, with the total count."),
        optional([
            ("query".to_string(), query_property()),
            ("select".to_string(), select::select_property(table)),
            ("skip".to_string(), json!({ "type": "number" })),
            (
                "limit".to_string(),
                json!({
                    "type": "number",
                    "description": format!("Default: {LIST_DEFAULT_LIMIT}, maximum: {LIST_MAX_LIMIT}.")
                }),
            ),
            ("sort".to_string(), sort_property()),
        ]),
    ));
    let update = fields_of(table, Write::Update);
    if !table.update_permissions().is_empty() && !update.properties.is_empty() {
        tools.push(record_tool(
            table,
            McpOperation::Update,
            ToolAnnotations::writes(format!("Update {one}"), true, reaches_outside),
            format!("Update one {one} by ID: only the fields sent change. {FIELDS_HINT}"),
            by_id(update.properties),
        ));
    }
    if !table.delete_permissions().is_empty() {
        tools.push(record_tool(
            table,
            McpOperation::Delete,
            ToolAnnotations::writes(format!("Delete {one}"), true, is_published),
            format!("Permanently delete one {one} by ID."),
            by_id([]),
        ));
    }
    tools.push(record_tool(
        table,
        McpOperation::Count,
        ToolAnnotations::reads(format!("Count {many}")),
        format!("Count {many}, all or those a filter matches."),
        optional([("query".to_string(), query_property())]),
    ));
    tools
}

/// The arguments of a tool that needs none of `properties`.
fn optional(properties: impl IntoIterator<Item = (String, Value)>) -> Fields {
    Fields {
        properties: properties.into_iter().collect(),
        required: Vec::new(),
    }
}

/// The arguments of a tool that works on one record: its ID, and `properties`.
fn by_id(properties: impl IntoIterator<Item = (String, Value)>) -> Fields {
    let id = json!({ "type": "string", "description": "ID." });
    Fields {
        properties: properties
            .into_iter()
            .chain([("id".to_string(), id)])
            .collect(),
        required: vec!["id"],
    }
}

/// How a list is sorted: by a field, by a field with the records that have no value first or
/// last, or by a field of a related record (`buildRecordSortProperty`).
fn sort_property() -> Value {
    let direction = json!({ "enum": SORT_DIRECTIONS });
    json!({
        "type": "object",
        "description": "For example {\"createdAt\":\"DESC\"}, or a related record's field: {\"<relation>\":{\"<field>\":\"ASC\"}}.",
        "additionalProperties": {
            "anyOf": [
                direction,
                {
                    "type": "object",
                    "properties": {
                        "direction": direction,
                        "nulls": { "enum": ["FIRST", "LAST"] }
                    },
                    "additionalProperties": false
                },
                { "type": "object", "additionalProperties": direction }
            ]
        }
    })
}

fn record_tool(
    table: &PgTableDescriptor,
    operation: McpOperation,
    annotations: ToolAnnotations,
    description: String,
    arguments: Fields,
) -> McpToolDescriptor {
    let one = tool_name_form(api_singular_name(table));
    let many = tool_name_form(api_plural_name(table));
    let (name, permissions) = match operation {
        McpOperation::Create => (format!("create_{one}"), table.create_permissions()),
        McpOperation::Update => (format!("update_{one}"), table.update_permissions()),
        McpOperation::Delete => (format!("delete_{one}"), table.delete_permissions()),
        McpOperation::List => (format!("list_{many}"), table.read_permissions()),
        McpOperation::Count => (format!("count_{many}"), table.read_permissions()),
        McpOperation::Read | McpOperation::Custom => {
            (format!("get_{one}"), table.read_permissions())
        }
    };
    let mut input_schema = Map::from_iter([
        ("type".to_string(), json!("object")),
        (
            "properties".to_string(),
            Value::Object(arguments.properties),
        ),
        ("additionalProperties".to_string(), json!(false)),
    ]);
    // A create says so also when it needs nothing, as Node's did.
    if operation == McpOperation::Create || !arguments.required.is_empty() {
        input_schema.insert("required".to_string(), json!(arguments.required));
    }
    McpToolDescriptor {
        name,
        description,
        input_schema: Value::Object(input_schema),
        access: match annotations.read_only_hint {
            true => McpToolAccess::Read,
            false => McpToolAccess::Write,
        },
        annotations,
        operation,
        table_name: Some(table.table_name.to_string()),
        crud_api_path: table.crud_api_path.map(ToString::to_string),
        required_permissions: permissions.iter().map(ToString::to_string).collect(),
        is_analytics: false,
    }
}
