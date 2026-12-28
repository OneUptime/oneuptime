//! The tools that help an agent find its way (Node's `Tools/HelperTools.ts`): what it can do
//! here, which kinds of record there are and the tools for each, and what one kind's fields are.
//! They answer from the tools the request may call, without credentials.

use crate::catalog::{
    is_js_whitespace, static_tool, tool_name_form, McpOperation, McpToolAccess, McpToolDescriptor,
    McpToolFailure, CALL_READ_TOOL_NAME,
};
use crate::resource_description::description_of;
use crate::toolsets;
use crate::workflow_tools::MOVE_IN_LIST_TOOL_NAME;
use ou_db_pg::list_order_spec;
use ou_schema_ir::{
    api_plural_name, api_singular_name, find_ch_table, find_pg_table, ChTableDescriptor,
    PgTableDescriptor,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

const HELP: &str = "oneuptime_help";
const LIST_RESOURCES: &str = "oneuptime_list_resources";
const DESCRIBE_RESOURCE: &str = "oneuptime_describe_resource";

/// How many resources a list answers that names neither a subject nor a number
/// (`DEFAULT_UNFILTERED_RESOURCES_LIMIT`), and the most any list does.
const DEFAULT_LIMIT: usize = 25;
const MAX_LIMIT: usize = 200;

/// What a kind of record is, by the name one of it goes by (`RESOURCE_DESCRIPTIONS`).
const DESCRIPTIONS: [(&str, &str); 33] = [
    ("Incident", "Represents service disruptions or issues affecting your systems. Track incident lifecycle from creation to resolution."),
    ("Monitor", "Defines what to monitor (websites, APIs, servers) and how to check their health and availability."),
    ("Alert", "Notifications triggered when monitors detect issues. Configures who gets notified and how."),
    ("Status Page", "Public-facing page showing the status of your services to your customers."),
    ("Maintenance Event", "Planned downtime events that inform users about expected service interruptions."),
    ("Team", "Groups of users with shared access to project resources."),
    ("On-Call Policy", "Defines escalation rules and schedules for incident response."),
    ("Incident State", "Represents the lifecycle states of incidents (e.g., Created, Acknowledged, Resolved)."),
    ("Monitor Status", "Represents the health states of monitors (e.g., Operational, Degraded, Offline)."),
    ("Incident Severity", "Severity levels for incidents (e.g., Critical, Major, Minor). List these to find the incidentSeverityId required by create_incident."),
    ("Alert State", "Lifecycle states of alerts (e.g., Created, Acknowledged, Resolved)."),
    ("Alert Severity", "Severity levels for alerts. List these to find the alertSeverityId required by create_alert."),
    ("Incident State Timeline", "History of state changes for incidents. Creating an entry changes the incident's state (this is how acknowledge/resolve work)."),
    ("Alert State Timeline", "History of state changes for alerts. Creating an entry changes the alert's state."),
    ("Incident Public Note", "Status-page-visible notes on incidents, seen by customers and subscribers."),
    ("Incident Internal Note", "Internal notes on incidents. Only the people who can see the incident can read them."),
    ("Incident Alert", "Links an alert to an incident (many-to-many). Create one to link an alert to an incident, delete it to unlink. List these by incidentId to see an incident's linked alerts, or by alertId to see the incidents an alert is linked to."),
    ("Alert Internal Note", "Internal notes on alerts. Only the people who can see the alert can read them."),
    ("Status Page Announcement", "Announcements posted to your status pages."),
    ("Scheduled Maintenance State", "Lifecycle states for maintenance events (e.g., Scheduled, Ongoing, Completed)."),
    ("Label", "Labels for organizing and filtering project resources."),
    ("Monitor Status Event", "History of monitor status changes — useful for investigating when a monitor went down or recovered."),
    ("Log", "OpenTelemetry log records from your services. Filter by time range and service."),
    ("Metric", "OpenTelemetry metrics from your services."),
    ("Span", "OpenTelemetry trace spans from your services."),
    ("Exception Instance", "Application exceptions captured via telemetry."),
    ("Monitor Log", "Raw probe results for monitors — explains why a monitor check passed or failed."),
    ("Service Level Objective", "Service Level Objectives (SLOs) with reliability targets, compliance windows, and error budgets."),
    ("On-Call Schedule", "On-call rotation schedules defining who is on call at any time across layers and handoffs."),
    ("Workflow", "Automated workflows connecting OneUptime events to webhooks, Slack, Jira, and external systems."),
    ("Runbook", "Reusable response checklists and scripted procedures that can be attached to incidents, alerts, or maintenance."),
    ("Service", "Applications and microservices tracked in your project, linking telemetry, monitors, SLOs, incidents, and owners."),
    ("Host", "Servers and virtual machines monitored in your project."),
];

/// The three tools, as they are listed (`generateHelperTools`).
pub(crate) fn helper_tool_descriptors() -> [McpToolDescriptor; 3] {
    let public = McpToolAccess::Public;
    [
        static_tool(
            HELP,
            "OneUptime Help",
            &format!("Get help and guidance for using the OneUptime MCP server. Returns information about available resources and common operations. Use this tool first to understand what you can do with OneUptime.

COMMON WORKFLOWS:
1. Orient yourself: Use oneuptime_whoami to see your project, oneuptime_list_resources to see what you can work with
2. List incidents: Use list_incidents to see current incidents
3. Respond: Use acknowledge_incident / resolve_incident / add_incident_note
4. Investigate: Use list_logs, list_metrics, list_spans, list_monitor_logs (always with a time-range filter)
5. Create incident: Use list_incident_severities to get a severity ID, then create_incident
6. Filter or sort on a field: Use {DESCRIBE_RESOURCE} to see a resource's fields
7. Read any other resource: Use {CALL_READ_TOOL_NAME} for read-only tools not listed in core
8. Set up monitoring: Use set_up_website_monitoring, set_up_paging and publish_status_page, one call each"),
            public,
            json!({
                "type": "object",
                "properties": {
                    "topic": {
                        "type": "string",
                        "description": "Optional topic to get help on.",
                        "enum": ["resources", "incidents", "monitors", "alerts", "workflows", "examples"],
                    },
                },
                "additionalProperties": false,
            }),
        ),
        static_tool(
            LIST_RESOURCES,
            "List OneUptime Resources",
            "List available OneUptime resources and their tools.",
            public,
            json!({
                "type": "object",
                "properties": {
                    "search": { "type": "string", "description": "Filter by name or tool." },
                    "toolset": { "type": "string", "description": "Filter by toolset name." },
                    "limit": { "type": "number", "description": format!("Max results (default {DEFAULT_LIMIT}).") },
                },
                "additionalProperties": false,
            }),
        ),
        static_tool(
            DESCRIBE_RESOURCE,
            "Describe OneUptime Resource",
            "Get the fields of one OneUptime resource: what each means, and how to filter, sort and select on it. Use it before filtering or sorting a list_ or count_ tool, or to understand a field of a create_ or update_ tool.",
            public,
            json!({
                "type": "object",
                "properties": {
                    "resource": {
                        "type": "string",
                        "description": "The resource, or any of its tools. Examples: \"Incident\", \"list_incidents\".",
                    },
                },
                "required": ["resource"],
                "additionalProperties": false,
            }),
        ),
    ]
}

/// Whether the tool `name` is one of the three.
pub(crate) fn is_helper_tool(name: &str) -> bool {
    matches!(name, HELP | LIST_RESOURCES | DESCRIBE_RESOURCE)
}

/// What the helper tool `name` answers a request that may call `tools`.
pub(crate) fn run_helper_tool(
    tools: &[&McpToolDescriptor],
    name: &str,
    arguments: &Map<String, Value>,
) -> Result<Value, McpToolFailure> {
    let answer = match name {
        HELP => Ok(help(&resources_of(tools), arguments.get("topic"))),
        LIST_RESOURCES => list_resources(tools, arguments),
        // The first releases with this server took the resource as `tableName`.
        _ => {
            let resource = arguments.get("resource");
            describe_resource(tools, resource.or_else(|| arguments.get("tableName")))
        }
    };
    Ok(answer?)
}

/// What a resource's records are.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Model {
    Record(&'static PgTableDescriptor),
    Telemetry(&'static ChTableDescriptor),
}

/// A kind of record or of telemetry, with the tools that work on it (`ResourceInfo`).
#[derive(Debug, Clone)]
pub(crate) struct Resource<'a> {
    pub(crate) model: Model,
    /// Its own tools, in the order they are listed.
    own: Vec<&'a McpToolDescriptor>,
}

impl Resource<'_> {
    fn name(&self) -> &'static str {
        match self.model {
            Model::Record(table) => table.table_name,
            Model::Telemetry(table) => table.table_name,
        }
    }

    pub(crate) fn singular(&self) -> &'static str {
        match self.model {
            Model::Record(table) => table.singular_name,
            Model::Telemetry(table) => table.singular_name,
        }
    }

    fn plural(&self) -> &'static str {
        match self.model {
            Model::Record(table) => table.plural_name,
            Model::Telemetry(table) => table.plural_name,
        }
    }

    /// Every name it goes by: a renamed one its tools' too.
    fn names(&self) -> Vec<&'static str> {
        let mut names = vec![self.name(), self.singular(), self.plural()];
        if let Model::Record(table) = self.model {
            names.extend([api_singular_name(table), api_plural_name(table)]);
        }
        names
    }

    fn description(&self) -> String {
        DESCRIPTIONS
            .iter()
            .find(|(singular, _)| *singular == self.singular())
            .map_or_else(
                || format!("Manages {} resources in OneUptime.", self.singular()),
                |(_, words)| (*words).to_string(),
            )
    }

    fn operations(&self) -> Vec<McpOperation> {
        self.own.iter().map(|tool| tool.operation).collect()
    }

    /// Its tools, each by what it does, and the one that moves its rows when they are a list in
    /// order: every such list shares that one, so no search finds them by it alone.
    pub(crate) fn tools(&self) -> Map<String, Value> {
        let mut tools: Map<String, Value> = self
            .own
            .iter()
            .filter_map(|tool| {
                let does = match tool.operation {
                    McpOperation::Create => "create",
                    McpOperation::Read => "get",
                    McpOperation::List => "list",
                    McpOperation::Update => "update",
                    McpOperation::Delete => "delete",
                    McpOperation::Count => "count",
                    McpOperation::Custom => return None,
                };
                Some((does.to_string(), json!(tool.name)))
            })
            .collect();
        if self.list_column().is_some() {
            tools.insert("move".to_string(), json!(MOVE_IN_LIST_TOOL_NAME));
        }
        tools
    }

    /// The column its rows are numbered by, when they are a list in order.
    pub(crate) fn list_column(&self) -> Option<&'static str> {
        match self.model {
            Model::Record(table) => list_order_spec(table.table_name).map(|spec| spec.column),
            Model::Telemetry(_) => None,
        }
    }

    fn is_in(&self, toolset: &str) -> bool {
        self.own.iter().any(|tool| toolsets::holds(toolset, tool))
    }

    fn is_found_by(&self, search: &str) -> bool {
        let found = |text: &str| text.to_lowercase().contains(search);
        self.names().into_iter().any(found)
            || found(&self.description())
            || self.tools().values().any(|t| t.as_str().is_some_and(found))
    }
}

/// The resources behind `tools`, in their order (`getResources`).
fn resources_of<'a>(tools: &[&'a McpToolDescriptor]) -> Vec<Resource<'a>> {
    let mut resources: Vec<Resource<'a>> = Vec::new();
    for tool in tools {
        let Some(table) = tool.table_name.as_deref() else {
            continue;
        };
        if let Some(known) = resources.iter_mut().find(|known| known.name() == table) {
            known.own.push(tool);
            continue;
        }
        let telemetry = || find_ch_table(table).map(Model::Telemetry);
        if let Some(model) = find_pg_table(table).map(Model::Record).or_else(telemetry) {
            let own = vec![*tool];
            resources.push(Resource { model, own });
        }
    }
    resources
}

/// The help of each topic that says the same on every server. The file is part of this crate, and
/// a test reads each topic.
fn topics() -> &'static Map<String, Value> {
    static TOPICS: OnceLock<Map<String, Value>> = OnceLock::new();
    TOPICS.get_or_init(|| {
        serde_json::from_str(include_str!("helper_tools/topics.json")).unwrap_or_default()
    })
}

/// `oneuptime_help` (`handleHelpTool`): what one topic says, and for any other the welcome.
fn help(resources: &[Resource<'_>], topic: Option<&Value>) -> Value {
    let general = json!("general");
    let topic = topic
        .filter(|topic| crate::tool_inputs::is_truthy(topic))
        .unwrap_or(&general);
    let data = match topic.as_str() {
        Some("resources") => json!({
            "resources": resources
                .iter()
                .map(|resource| json!({
                    "name": resource.name(),
                    "singularName": resource.singular(),
                    "pluralName": resource.plural(),
                    "description": resource.description(),
                    "availableOperations": resource.operations(),
                }))
                .collect::<Vec<_>>(),
            "hint": format!("Use the specific tool for each operation (e.g. list_incidents, create_incident, get_incident). Any read-only tool (get_*, list_*, count_*) not listed directly in the default core toolset can be invoked via {CALL_READ_TOOL_NAME}."),
        }),
        Some(known) if known != "general" && topics().contains_key(known) => {
            topics()[known].clone()
        }
        _ => {
            let mut welcome = topics()
                .get("general")
                .cloned()
                .unwrap_or_else(|| json!({}));
            welcome["resourceCount"] = json!(resources.len());
            welcome
        }
    };
    json!({ "success": true, "topic": topic, "data": data })
}

/// The text of an argument, without the spaces around it, when it has any.
fn text_of<'a>(arguments: &'a Map<String, Value>, argument: &str) -> Option<&'a str> {
    let text = arguments.get(argument)?.as_str()?;
    let text = text.trim_matches(is_js_whitespace);
    (!text.is_empty()).then_some(text)
}

/// `oneuptime_list_resources` (`handleListResourcesTool`): the resources a word or a toolset
/// finds, the everyday ones first when nothing narrows them down, and the tools that read across
/// resources.
fn list_resources(
    tools: &[&McpToolDescriptor],
    arguments: &Map<String, Value>,
) -> Result<Value, String> {
    let search = text_of(arguments, "search").map(str::to_lowercase);
    let toolset = match text_of(arguments, "toolset") {
        None => None,
        Some(asked) => Some(toolsets::normalize_toolset_name(asked).ok_or_else(|| {
            format!(
                "Unknown toolset \"{asked}\". Valid toolsets are: {}.",
                toolsets::AVAILABLE_TOOLSETS.join(", ")
            )
        })?),
    };
    let all = resources_of(tools);
    let mut found: Vec<&Resource<'_>> = all
        .iter()
        .filter(|resource| toolset.is_none_or(|toolset| resource.is_in(toolset)))
        .filter(|resource| {
            let search = search.as_deref();
            search.is_none_or(|search| resource.is_found_by(search))
        })
        .collect();
    let is_unfiltered = search.is_none() && toolset.is_none();
    if is_unfiltered && found.len() > DEFAULT_LIMIT {
        found.sort_by_key(|resource| !resource.is_in("core"));
    }
    let limit = match arguments.get("limit").and_then(Value::as_f64) {
        Some(asked) => asked.floor().clamp(1.0, MAX_LIMIT as f64) as usize,
        None if is_unfiltered => DEFAULT_LIMIT,
        None => MAX_LIMIT,
    };
    let total = found.len();
    found.truncate(limit);

    let read_the_rest = format!("Any read-only tool (get_*, list_*, count_*) listed can be invoked via '{CALL_READ_TOOL_NAME}' even when not listed directly in the default core toolset. To call write tools outside core, connect with ?toolsets=all or the relevant domain toolset.");
    let mut answer = json!({
        "success": true,
        "totalResources": total,
        "returnedCount": found.len(),
        "resources": found
            .iter()
            .map(|resource| json!({
                "name": resource.name(),
                "singularName": resource.singular(),
                "pluralName": resource.plural(),
                "description": resource.description(),
                "operations": resource.operations(),
                "tools": resource.tools(),
            }))
            .collect::<Vec<_>>(),
    });
    if found.len() < total {
        answer["truncated"] = json!(true);
        answer["toolsetSummary"] = toolset_summary(&all);
        answer["hint"] = json!(format!(
            "Showing {} of {total} resources. Pass {{ search: \"keyword\" }} or {{ toolset: \"<name>\" }} (or a higher {{ limit }}) to inspect specific domains. {read_the_rest}",
            found.len()
        ));
    } else {
        answer["hint"] = json!(read_the_rest);
    }
    let readers = readers_across_resources(tools, toolset, search.as_deref());
    if !readers.is_empty() {
        answer["readOnlyWorkflowTools"] = json!(readers);
    }
    if let Some(search) = search {
        answer["search"] = json!(search);
    }
    if let Some(toolset) = toolset {
        answer["toolset"] = json!(toolset);
    }
    Ok(answer)
}

/// How many resources each toolset holds (`buildToolsetSummary`).
fn toolset_summary(resources: &[Resource<'_>]) -> Value {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for resource in resources {
        for toolset in toolsets::toolsets_of_table(resource.name()) {
            *counts.entry(toolset).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .map(|(toolset, count)| json!({ "toolset": toolset, "resourceCount": count }))
        .collect()
}

/// The tools that read a project and are no one resource's, by a toolset and a word.
fn readers_across_resources(
    tools: &[&McpToolDescriptor],
    toolset: Option<&str>,
    search: Option<&str>,
) -> Vec<Value> {
    let is_found = |tool: &McpToolDescriptor| {
        search.is_none_or(|search| {
            [&tool.name, &tool.annotations.title, &tool.description]
                .into_iter()
                .any(|text| text.to_lowercase().contains(search))
        })
    };
    tools
        .iter()
        .filter(|tool| {
            tool.table_name.is_none()
                && tool.access == McpToolAccess::Read
                && tool.name != CALL_READ_TOOL_NAME
        })
        .filter(|tool| toolset.is_none_or(|toolset| toolsets::holds(toolset, tool)))
        .filter(|tool| is_found(tool))
        .map(|tool| json!({ "name": tool.name, "title": tool.annotations.title }))
        .collect()
}

/// `oneuptime_describe_resource` (`handleDescribeResourceTool`): one resource, by any of its
/// names or of its tools.
fn describe_resource(tools: &[&McpToolDescriptor], asked: Option<&Value>) -> Result<Value, String> {
    let resources = resources_of(tools);
    let found = asked.and_then(Value::as_str).and_then(|asked| {
        let wanted = tool_name_form(asked);
        resources.iter().find(|resource| {
            resource
                .names()
                .into_iter()
                .any(|name| tool_name_form(name) == wanted)
                || resource.own.iter().any(|tool| tool.is_called(&wanted))
        })
    });
    let found = found.ok_or_else(|| {
        format!(
            "Unknown resource {}. Use {LIST_RESOURCES} to see the resources.",
            asked.map_or_else(|| "undefined".to_owned(), Value::to_string)
        )
    })?;
    Ok(description_of(found))
}
