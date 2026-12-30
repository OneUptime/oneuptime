//! The hand-written tools of OneUptime's MCP server that act on incidents and alerts, and the
//! one that moves a row of an ordered list (Node's `WorkflowTools.ts` and `MoveInList.ts`).
//!
//! Node made each of these calls to its own API as the caller. Here each runs the same reads and
//! writes through `PgService` under the caller's `InteractionProps`, so the models' permissions,
//! their checks of the project a record belongs to, and their hooks apply as they do to the
//! dashboard's writes (#14465): acknowledging an incident writes its state timeline row, whose
//! hooks move the incident and notify as the dashboard's button does.

use crate::catalog::{
    listed_order, tool_name_form, McpOperation, McpToolAccess, McpToolDescriptor, McpToolFailure,
    ToolAnnotations,
};
use ou_db_pg::{find_table, list_order_spec, CreateBy, InteractionProps, PgService};
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// `acknowledge_incident`.
pub const ACKNOWLEDGE_INCIDENT_TOOL_NAME: &str = "acknowledge_incident";
/// `resolve_incident`.
pub const RESOLVE_INCIDENT_TOOL_NAME: &str = "resolve_incident";
/// `acknowledge_alert`.
pub const ACKNOWLEDGE_ALERT_TOOL_NAME: &str = "acknowledge_alert";
/// `resolve_alert`.
pub const RESOLVE_ALERT_TOOL_NAME: &str = "resolve_alert";
/// `add_incident_note`.
pub const ADD_INCIDENT_NOTE_TOOL_NAME: &str = "add_incident_note";
/// `add_alert_note`.
pub const ADD_ALERT_NOTE_TOOL_NAME: &str = "add_alert_note";
/// `oneuptime_move_in_list` (`MOVE_IN_LIST_TOOL_NAME`).
pub const MOVE_IN_LIST_TOOL_NAME: &str = "oneuptime_move_in_list";

/// The tools this module runs.
pub const WORKFLOW_TOOL_NAMES: &[&str] = &[
    ACKNOWLEDGE_INCIDENT_TOOL_NAME,
    RESOLVE_INCIDENT_TOOL_NAME,
    ACKNOWLEDGE_ALERT_TOOL_NAME,
    RESOLVE_ALERT_TOOL_NAME,
    ADD_INCIDENT_NOTE_TOOL_NAME,
    ADD_ALERT_NOTE_TOOL_NAME,
    MOVE_IN_LIST_TOOL_NAME,
];

/// Whether this module runs the tool `name`.
pub fn is_workflow_tool(name: &str) -> bool {
    WORKFLOW_TOOL_NAMES.contains(&name)
}

/// A tool that changes something in the caller's project (`writeToolAnnotations`): open-world
/// when what it changes is published, on a status page and to its subscribers.
fn write_tool(
    name: &str,
    title: &str,
    description: &str,
    input_schema: Value,
    published: bool,
) -> McpToolDescriptor {
    McpToolDescriptor {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema,
        annotations: ToolAnnotations {
            title: title.to_owned(),
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: false,
            open_world_hint: published,
        },
        access: McpToolAccess::Write,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        is_analytics: false,
    }
}

fn id_schema(key: &str, description: &str) -> Value {
    json!({
        "type": "object",
        "properties": { key: { "type": "string", "description": description } },
        "required": [key],
        "additionalProperties": false,
    })
}

/// The tools that act on incidents and alerts, as Node's `WORKFLOW_TOOL_DEFINITIONS` describe
/// them.
pub fn workflow_tool_descriptors() -> Vec<McpToolDescriptor> {
    vec![
        write_tool(
            ACKNOWLEDGE_INCIDENT_TOOL_NAME,
            "Acknowledge Incident",
            "Acknowledge an incident: marks it as being worked on by moving it to the project's 'Acknowledged' state. Equivalent to pressing 'Acknowledge' in the OneUptime dashboard. An incident that is already acknowledged - in the Acknowledged state, a state placed after it, or resolved - is left as it is.",
            id_schema(
                "incidentId",
                "UUID of the incident to acknowledge. Use list_incidents to find it.",
            ),
            true,
        ),
        write_tool(
            RESOLVE_INCIDENT_TOOL_NAME,
            "Resolve Incident",
            "Resolve an incident: moves it to the project's 'Resolved' state. Equivalent to pressing 'Resolve' in the OneUptime dashboard.",
            id_schema(
                "incidentId",
                "UUID of the incident to resolve. Use list_incidents to find it.",
            ),
            true,
        ),
        write_tool(
            ACKNOWLEDGE_ALERT_TOOL_NAME,
            "Acknowledge Alert",
            "Acknowledge an alert: marks it as being worked on by moving it to the project's 'Acknowledged' state. An alert that is already acknowledged - in the Acknowledged state, a state placed after it, or resolved - is left as it is.",
            id_schema(
                "alertId",
                "UUID of the alert to acknowledge. Use list_alerts to find it.",
            ),
            false,
        ),
        write_tool(
            RESOLVE_ALERT_TOOL_NAME,
            "Resolve Alert",
            "Resolve an alert: moves it to the project's 'Resolved' state.",
            id_schema(
                "alertId",
                "UUID of the alert to resolve. Use list_alerts to find it.",
            ),
            false,
        ),
        write_tool(
            ADD_INCIDENT_NOTE_TOOL_NAME,
            "Add Incident Note",
            "Add a note to an incident. Only the people who can see the incident in OneUptime can read an internal note; public notes are posted to the status page for subscribers/customers. Markdown is supported.",
            json!({
                "type": "object",
                "properties": {
                    "incidentId": { "type": "string", "description": "UUID of the incident to annotate." },
                    "note": { "type": "string", "description": "The note content (Markdown supported)." },
                    "visibility": {
                        "type": "string",
                        "enum": ["internal", "public"],
                        "description": "Where the note is visible: 'internal' (only the people who can see the incident, default) or 'public' (posted to the status page).",
                        "default": "internal",
                    },
                },
                "required": ["incidentId", "note"],
                "additionalProperties": false,
            }),
            // A public note is; an internal one is not, but the tool can post either.
            true,
        ),
        write_tool(
            ADD_ALERT_NOTE_TOOL_NAME,
            "Add Alert Note",
            "Add an internal note to an alert. Only the people who can see the alert in OneUptime can read it. Markdown is supported.",
            json!({
                "type": "object",
                "properties": {
                    "alertId": { "type": "string", "description": "UUID of the alert to annotate." },
                    "note": { "type": "string", "description": "The note content (Markdown supported)." },
                },
                "required": ["alertId", "note"],
                "additionalProperties": false,
            }),
            false,
        ),
    ]
}

/// `oneuptime_move_in_list`, as Node's `getMoveInListToolDefinition` describes it.
pub fn move_in_list_tool_descriptor() -> McpToolDescriptor {
    let lists = movable_lists();
    let resources: Vec<&str> = lists.iter().map(|list| list.singular_name).collect();
    write_tool(
        MOVE_IN_LIST_TOOL_NAME,
        "Move Row in List",
        "Move a row of an ordered list, such as an incident severity or a monitor status, to another row's place in it, as dragging it in the OneUptime dashboard does: it lands just above that row when it comes from below, just below it when it comes from above, and the list is numbered from the top again. Returns each row whose number changed. An update_ tool's write of the number places only that row and moves no other.",
        json!({
            "type": "object",
            "properties": {
                "resource": { "type": "string", "enum": resources },
                "id": { "type": "string", "description": "ID of the row to move." },
                "placeOfId": { "type": "string", "description": "ID of the row whose place it takes, in the same list." },
            },
            "required": ["resource", "id", "placeOfId"],
            "additionalProperties": false,
        }),
        // A move of a status page's groups or resources changes what the page shows.
        lists
            .iter()
            .any(|list| list.table.table_name.starts_with("StatusPage")),
    )
}

// ============================================================================
// Arguments (ToolArguments.ts)
// ============================================================================

/// An ID the tool reads or writes by: a UUID, or the call is refused (`requireUuid`).
fn require_uuid(args: &Map<String, Value>, key: &str) -> Result<Uuid, String> {
    let value = match args.get(key) {
        Some(Value::String(value)) if !value.is_empty() => value,
        _ => return Err(format!("'{key}' is required.")),
    };
    Uuid::parse_str(value).map_err(|_| {
        format!(
            "'{key}' must be a UUID like \"550e8400-e29b-41d4-a716-446655440000\". Use the corresponding list tool to find valid IDs."
        )
    })
}

/// Text the tool needs, with something in it besides spaces (`requireString`).
fn require_string(args: &Map<String, Value>, key: &str) -> Result<String, String> {
    match args.get(key) {
        Some(Value::String(value)) if !value.trim().is_empty() => Ok(value.clone()),
        _ => Err(format!("'{key}' is required.")),
    }
}

// ============================================================================
// Acknowledge and resolve (changeState)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Incident,
    Alert,
}

impl Kind {
    const fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }

    const fn record_table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }

    const fn state_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentState",
            Self::Alert => "AlertState",
        }
    }

    const fn timeline_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentStateTimeline",
            Self::Alert => "AlertStateTimeline",
        }
    }

    const fn id_field(self) -> &'static str {
        match self {
            Self::Incident => "incidentId",
            Self::Alert => "alertId",
        }
    }

    const fn state_field(self) -> &'static str {
        match self {
            Self::Incident => "incidentStateId",
            Self::Alert => "alertStateId",
        }
    }

    const fn current_state_column(self) -> &'static str {
        match self {
            Self::Incident => "currentIncidentStateId",
            Self::Alert => "currentAlertStateId",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flag {
    Acknowledged,
    Resolved,
}

impl Flag {
    const fn column(self) -> &'static str {
        match self {
            Self::Acknowledged => "isAcknowledgedState",
            Self::Resolved => "isResolvedState",
        }
    }

    const fn friendly(self) -> &'static str {
        match self {
            Self::Acknowledged => "Acknowledged",
            Self::Resolved => "Resolved",
        }
    }

    const fn verb(self) -> &'static str {
        match self {
            Self::Acknowledged => "acknowledge",
            Self::Resolved => "resolve",
        }
    }
}

/// Who the caller is, in a sentence about what it may lack (`describeCaller`).
const fn describe_caller(is_oauth: bool) -> &'static str {
    if is_oauth {
        "Your account"
    } else {
        "The API key"
    }
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_table(name).ok_or_else(|| format!("No table is named {name}."))
}

fn select(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_owned(), Value::Bool(true)))
        .collect()
}

/// A list order number as Node reads one (`toListOrderNumber`): a number, or a numeric string.
fn order_of(row: &Map<String, Value>) -> Option<f64> {
    match row.get("order") {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
}

fn text_of(row: &Map<String, Value>, column: &str) -> String {
    row.get(column)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn is_true(row: &Map<String, Value>, column: &str) -> bool {
    row.get(column) == Some(&Value::Bool(true))
}

/// The project's state a flag names: the first from the top that carries it, the one the
/// dashboard's Acknowledge and Resolve move a record into (`findStateId`).
async fn find_state(
    service: &PgService,
    props: &InteractionProps,
    kind: Kind,
    flag: Flag,
    is_oauth: bool,
) -> Result<Map<String, Value>, McpToolFailure> {
    let mut query = Map::new();
    query.insert(flag.column().to_owned(), Value::Bool(true));
    let mut sort = Map::new();
    sort.insert("order".to_owned(), json!("ASC"));
    let found = service
        .find_by(
            table(kind.state_table())?,
            query,
            Some(&select(&["_id", "name", "order"])),
            Some(&sort),
            0,
            1,
            props,
            false,
        )
        .await
        .map_err(|error| McpToolFailure::of_refusal(&error))?;
    found
        .rows
        .into_iter()
        .next()
        .filter(|row| row.get("_id").is_some_and(|id| !id.is_null()))
        .ok_or_else(|| {
            McpToolFailure::from(format!(
                "Could not find the project's '{}' {} state. {} may lack permission to read {} states.",
                flag.friendly(),
                kind.noun(),
                describe_caller(is_oauth),
                kind.noun()
            ))
        })
}

/// The state a record is in now, or `None` when the record or its state could not be read - the
/// write that follows then gets the model's own answer (`findCurrentState`).
async fn find_current_state(
    service: &PgService,
    props: &InteractionProps,
    kind: Kind,
    id: Uuid,
) -> Option<Map<String, Value>> {
    let record = service
        .find_one_by_id(
            table(kind.record_table()).ok()?,
            id,
            Some(&select(&["_id", kind.current_state_column()])),
            props,
        )
        .await
        .ok()??;
    let state_id = record
        .get(kind.current_state_column())
        .and_then(Value::as_str)
        .and_then(|raw| Uuid::parse_str(raw).ok())?;
    service
        .find_one_by_id(
            table(kind.state_table()).ok()?,
            state_id,
            Some(&select(&[
                "_id",
                "name",
                "order",
                "isAcknowledgedState",
                "isResolvedState",
            ])),
            props,
        )
        .await
        .ok()?
}

/// Whether a record in `current` is acknowledged already, by the one rule
/// (`AcknowledgedStateUtil.isStateAcknowledged`, given the project's Acknowledged state): it is in
/// the Acknowledged state, a resolved one, or a state placed at or after the Acknowledged one.
fn is_state_acknowledged(acknowledged: &Map<String, Value>, current: &Map<String, Value>) -> bool {
    if is_true(current, "isAcknowledgedState") || is_true(current, "isResolvedState") {
        return true;
    }
    matches!(
        (order_of(current), order_of(acknowledged)),
        (Some(current), Some(acknowledged)) if current >= acknowledged
    )
}

/// The project column of `table_name` filled with the caller's project, as a create through the
/// API fills it.
fn with_project(
    table_name: &str,
    mut data: Map<String, Value>,
    project_id: Option<&str>,
) -> Map<String, Value> {
    if let (Some(column), Some(project_id)) = (
        find_table(table_name).and_then(|t| t.tenant_column),
        project_id,
    ) {
        data.entry(column.to_owned())
            .or_insert_with(|| Value::String(project_id.to_owned()));
    }
    data
}

/// Acknowledge or resolve an incident or an alert by writing its state timeline row, as the
/// dashboard does (`changeState`).
async fn change_state(
    service: &PgService,
    props: &InteractionProps,
    project_id: Option<&str>,
    is_oauth: bool,
    kind: Kind,
    flag: Flag,
    id: Uuid,
) -> Result<Value, McpToolFailure> {
    let state = find_state(service, props, kind, flag, is_oauth).await?;
    let state_id = text_of(&state, "_id");
    let state_name = text_of(&state, "name");

    // Acknowledge is for a record not acknowledged yet; one that is already is left as it is,
    // as the dashboard, Slack and Microsoft Teams leave it.
    if flag == Flag::Acknowledged {
        if let Some(current) = find_current_state(service, props, kind, id).await {
            if is_state_acknowledged(&state, &current) {
                let current_name = match text_of(&current, "name") {
                    name if name.is_empty() => "its current state".to_owned(),
                    name => name,
                };
                return Err(McpToolFailure::from(format!(
                    "{} {id} is already acknowledged: it is in '{current_name}', which is '{state_name}' or a state after it. It was left as it is.",
                    kind.title()
                )));
            }
        }
    }

    let mut data = Map::new();
    data.insert(kind.id_field().to_owned(), Value::String(id.to_string()));
    data.insert(kind.state_field().to_owned(), Value::String(state_id));
    let data = with_project(kind.timeline_table(), data, project_id);
    service
        .create_with(
            table(kind.timeline_table())?,
            CreateBy::new(data, props.clone()),
        )
        .await
        .map_err(|error| McpToolFailure::of_refusal(&error))?;

    let mut answer = Map::new();
    answer.insert("success".to_owned(), Value::Bool(true));
    answer.insert(
        "operation".to_owned(),
        Value::String(format!("{}_{}", flag.verb(), kind.noun())),
    );
    answer.insert(kind.id_field().to_owned(), Value::String(id.to_string()));
    answer.insert("newState".to_owned(), Value::String(state_name.clone()));
    answer.insert(
        "message".to_owned(),
        Value::String(format!("{} moved to state '{state_name}'.", kind.title())),
    );
    Ok(Value::Object(answer))
}

// ============================================================================
// Notes
// ============================================================================

async fn create_note(
    service: &PgService,
    props: &InteractionProps,
    project_id: Option<&str>,
    table_name: &str,
    id_field: &str,
    id: Uuid,
    note: String,
) -> Result<Option<String>, McpToolFailure> {
    let mut data = Map::new();
    data.insert(id_field.to_owned(), Value::String(id.to_string()));
    data.insert("note".to_owned(), Value::String(note));
    let data = with_project(table_name, data, project_id);
    let created = service
        .create_with(table(table_name)?, CreateBy::new(data, props.clone()))
        .await
        .map_err(|error| McpToolFailure::of_refusal(&error))?;
    Ok(created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .map(str::to_owned))
}

async fn add_incident_note(
    service: &PgService,
    props: &InteractionProps,
    project_id: Option<&str>,
    args: &Map<String, Value>,
) -> Result<Value, McpToolFailure> {
    let incident_id = require_uuid(args, "incidentId")?;
    let note = require_string(args, "note")?;
    let public = args.get("visibility").and_then(Value::as_str) == Some("public");
    let table_name = if public {
        "IncidentPublicNote"
    } else {
        "IncidentInternalNote"
    };
    let note_id = create_note(
        service,
        props,
        project_id,
        table_name,
        "incidentId",
        incident_id,
        note,
    )
    .await?;
    Ok(json!({
        "success": true,
        "operation": ADD_INCIDENT_NOTE_TOOL_NAME,
        "incidentId": incident_id.to_string(),
        "visibility": if public { "public" } else { "internal" },
        "noteId": note_id,
        "message": if public {
            "Public note posted — it is visible on the status page."
        } else {
            "Internal note added — only the people who can see the incident can read it."
        },
    }))
}

async fn add_alert_note(
    service: &PgService,
    props: &InteractionProps,
    project_id: Option<&str>,
    args: &Map<String, Value>,
) -> Result<Value, McpToolFailure> {
    let alert_id = require_uuid(args, "alertId")?;
    let note = require_string(args, "note")?;
    let note_id = create_note(
        service,
        props,
        project_id,
        "AlertInternalNote",
        "alertId",
        alert_id,
        note,
    )
    .await?;
    Ok(json!({
        "success": true,
        "operation": ADD_ALERT_NOTE_TOOL_NAME,
        "alertId": alert_id.to_string(),
        "noteId": note_id,
        "message": "Internal note added to the alert.",
    }))
}

// ============================================================================
// Move in list (MoveInList.ts)
// ============================================================================

/// A list whose rows `oneuptime_move_in_list` moves (`MovableList`).
#[derive(Debug, Clone)]
pub struct MovableList {
    /// The model's table.
    pub table: &'static PgTableDescriptor,
    /// What the tool's `resource` names it by: "Incident Severity".
    pub singular_name: &'static str,
    /// The column its rows are numbered by.
    pub column: &'static str,
    names: Vec<String>,
}

/// The lists the tool moves rows of: each model the MCP server offers, with an API and a
/// numbered list (`getMovableLists`).
pub fn movable_lists() -> Vec<MovableList> {
    let mut tables: Vec<&'static PgTableDescriptor> = pg_tables()
        .iter()
        .filter(|table| table.enable_mcp && table.crud_api_path.is_some())
        .collect();
    tables.sort_by_key(|table| listed_order::place_of(table.table_name));
    tables
        .into_iter()
        .filter_map(|table| {
            let spec = list_order_spec(table.table_name)?;
            let singular = tool_name_form(table.singular_name);
            let plural = tool_name_form(table.plural_name);
            let mut names = vec![
                tool_name_form(table.table_name),
                singular.clone(),
                plural.clone(),
            ];
            for verb in ["create", "get", "update", "delete"] {
                names.push(format!("{verb}_{singular}"));
            }
            for verb in ["list", "count"] {
                names.push(format!("{verb}_{plural}"));
            }
            Some(MovableList {
                table,
                singular_name: table.singular_name,
                column: spec.column,
                names,
            })
        })
        .collect()
}

/// The list `resource` names, by any of its names or tools (`findMovableList`).
pub fn find_movable_list(resource: &str) -> Option<MovableList> {
    let wanted = tool_name_form(resource);
    if wanted.is_empty() {
        return None;
    }
    movable_lists()
        .into_iter()
        .find(|list| list.names.contains(&wanted))
}

async fn move_in_list(
    service: &PgService,
    props: &InteractionProps,
    args: &Map<String, Value>,
) -> Result<Value, McpToolFailure> {
    let resource = args.get("resource").and_then(Value::as_str).unwrap_or("");
    let Some(list) = find_movable_list(resource) else {
        let names: Vec<&str> = movable_lists()
            .iter()
            .map(|list| list.singular_name)
            .collect();
        return Err(McpToolFailure::from(format!(
            "{} is no list whose rows can be moved. Pass resource as one of: {}.",
            args.get("resource").cloned().unwrap_or(Value::Null),
            names.join(", ")
        )));
    };
    let id = require_uuid(args, "id")?;
    let place_of_id = require_uuid(args, "placeOfId")?;
    let moved = service
        .move_in_list(list.table, id, place_of_id, props)
        .await
        .map_err(|error| McpToolFailure::of_refusal(&error))?;
    let changed = moved.to_wire_json()["changedRows"].clone();
    let count = changed.as_array().map_or(0, Vec::len);
    let message = if count == 0 {
        format!(
            "{} {id} is in that place already: nothing changed.",
            list.singular_name
        )
    } else {
        format!(
            "Moved {} {id} to the place of {place_of_id}. {count} {} a new {}: each is in changedRows.",
            list.singular_name,
            if count == 1 { "row has" } else { "rows have" },
            list.column
        )
    };
    Ok(json!({
        "success": true,
        "operation": MOVE_IN_LIST_TOOL_NAME,
        "resourceType": list.singular_name,
        "resourceId": id.to_string(),
        "placeOfId": place_of_id.to_string(),
        "column": list.column,
        "changedRows": changed,
        "message": message,
    }))
}

/// Runs the workflow tool `name` as the caller (`handleWorkflowTool`), or `None` when this module
/// does not run it.
pub async fn run_workflow_tool(
    service: &PgService,
    props: &InteractionProps,
    project_id: Option<&str>,
    is_oauth: bool,
    name: &str,
    args: &Map<String, Value>,
) -> Option<Result<Value, McpToolFailure>> {
    let state_change =
        |kind: Kind, flag: Flag, key: &str| require_uuid(args, key).map(|id| (kind, flag, id));
    let result = match name {
        ACKNOWLEDGE_INCIDENT_TOOL_NAME
        | RESOLVE_INCIDENT_TOOL_NAME
        | ACKNOWLEDGE_ALERT_TOOL_NAME
        | RESOLVE_ALERT_TOOL_NAME => {
            let parsed = match name {
                ACKNOWLEDGE_INCIDENT_TOOL_NAME => {
                    state_change(Kind::Incident, Flag::Acknowledged, "incidentId")
                }
                RESOLVE_INCIDENT_TOOL_NAME => {
                    state_change(Kind::Incident, Flag::Resolved, "incidentId")
                }
                ACKNOWLEDGE_ALERT_TOOL_NAME => {
                    state_change(Kind::Alert, Flag::Acknowledged, "alertId")
                }
                _ => state_change(Kind::Alert, Flag::Resolved, "alertId"),
            };
            match parsed {
                Ok((kind, flag, id)) => {
                    change_state(service, props, project_id, is_oauth, kind, flag, id).await
                }
                Err(message) => Err(McpToolFailure::from(message)),
            }
        }
        ADD_INCIDENT_NOTE_TOOL_NAME => add_incident_note(service, props, project_id, args).await,
        ADD_ALERT_NOTE_TOOL_NAME => add_alert_note(service, props, project_id, args).await,
        MOVE_IN_LIST_TOOL_NAME => move_in_list(service, props, args).await,
        _ => return None,
    };
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read_as_nodes_tool_names_are_written() {
        assert_eq!(tool_name_form("IncidentSeverity"), "incident_severity");
        assert_eq!(tool_name_form("Incident Severity"), "incident_severity");
        assert_eq!(
            tool_name_form("list_incident_severities"),
            "list_incident_severities"
        );
        assert_eq!(tool_name_form("  --Monitor  Status-- "), "monitor_status");
    }

    #[test]
    fn a_list_is_found_by_its_names_and_tools() {
        let severity = find_movable_list("Incident Severity").map(|l| l.table.table_name);
        assert_eq!(severity, Some("IncidentSeverity"));
        assert_eq!(
            find_movable_list("IncidentSeverity").map(|l| l.table.table_name),
            severity
        );
        assert!(find_movable_list("").is_none());
        assert!(find_movable_list("Incident").is_none());
    }

    #[test]
    fn acknowledged_is_the_state_at_or_after_the_acknowledged_one() {
        let acknowledged: Map<String, Value> = json!({ "_id": "a", "order": 2 })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let state = |value: Value| value.as_object().cloned().unwrap_or_default();
        assert!(!is_state_acknowledged(
            &acknowledged,
            &state(json!({ "order": 1 }))
        ));
        assert!(is_state_acknowledged(
            &acknowledged,
            &state(json!({ "order": 2 }))
        ));
        assert!(is_state_acknowledged(
            &acknowledged,
            &state(json!({ "order": 3 }))
        ));
        assert!(is_state_acknowledged(
            &acknowledged,
            &state(json!({ "order": 1, "isResolvedState": true }))
        ));
        assert!(!is_state_acknowledged(&acknowledged, &state(json!({}))));
    }

    #[test]
    fn ids_are_refused_in_nodes_words() {
        let args: Map<String, Value> = json!({ "incidentId": "INC-1" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            require_uuid(&args, "incidentId").err().as_deref(),
            Some("'incidentId' must be a UUID like \"550e8400-e29b-41d4-a716-446655440000\". Use the corresponding list tool to find valid IDs.")
        );
        assert_eq!(
            require_uuid(&Map::new(), "alertId").err().as_deref(),
            Some("'alertId' is required.")
        );
        assert_eq!(
            require_string(
                &json!({"note": "  "})
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                "note"
            )
            .err()
            .as_deref(),
            Some("'note' is required.")
        );
    }

    #[tokio::test]
    async fn find_state_missing_and_move_in_list_unknown_resource_refuse_in_nodes_words(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let project_id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, 'McpProj', $2)"#,
        )
        .bind(&project_id)
        .bind(format!("mcp-{}", &project_id[..8]))
        .execute(&pool)
        .await?;
        let mut props = InteractionProps::root();
        props.tenant_id = Some(project_id.clone());

        // No acknowledged incident state exists -> refuses naming caller kind.
        let oauth_err = find_state(&service, &props, Kind::Incident, Flag::Acknowledged, true)
            .await
            .err()
            .ok_or("expected missing state error for OAuth")?;
        assert!(oauth_err.message.contains("'Acknowledged' incident state"));
        assert!(oauth_err
            .message
            .contains("Your account may lack permission"));

        let key_err = find_state(&service, &props, Kind::Alert, Flag::Resolved, false)
            .await
            .err()
            .ok_or("expected missing state error for API key")?;
        assert!(key_err.message.contains("'Resolved' alert state"));
        assert!(key_err.message.contains("The API key may lack permission"));

        // Invalid resource name in move_in_list lists all valid resources.
        let bad_args = json!({ "resource": "NotAMovableTable" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let move_err = move_in_list(&service, &props, &bad_args)
            .await
            .err()
            .ok_or("expected move_in_list refusal")?;
        assert!(move_err
            .message
            .contains("is no list whose rows can be moved"));
        Ok(())
    }
}
