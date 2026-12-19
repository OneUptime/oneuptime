//! Ask AI's setup actions as MCP tools (Node's `SetupTools.ts`, #7241, #10041): the outcomes a
//! person sets up in OneUptime, one call each, rather than one table at a time - a website
//! monitor with the website guided setup's criteria, another kind of monitor, a service's
//! recommended monitor, an SLO, and a status page with monitors on it.
//!
//! They build no record here. Each call is sent to `POST /api/setup-actions/run` as the caller
//! (`ou_ai::setup_actions::runner`), which runs Ask AI's own action for it - the same prepare, the
//! same checks before anything is made, the same writes as the person - so an agent and Ask AI
//! set the same things up, and cannot drift. Their arguments are Ask AI's; their words are the
//! agent's, and each says what it makes, since an MCP client has no approval card: the client
//! asks the person before a tool that is not read-only, by itself.
//!
//! Setting things up acts as the person who signed in (OAuth): the monitor is theirs, as in Ask
//! AI. A project API key is not a person, so it is refused, before any request, in the words the
//! route says too.
//!
//! Node's other setup tools - `apply_setup_health_fix`, `set_up_paging`,
//! `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`,
//! `add_monitors_to_status_page` and `who_is_told` - wait for their actions to be ported to this
//! server (`TOOLS_NOT_OFFERED_YET`, #14784).

use serde_json::{json, Map, Value};

use ou_ai::setup_actions::runner::api_key_refusal;

use crate::api_client::McpApiClient;
use crate::catalog::{
    McpOperation, McpToolAccess, McpToolDescriptor, McpToolFailure, ToolAnnotations,
    ToolExecutionContext,
};
use crate::telemetry_tools::credential_headers;

/// The route that runs them (`/api` + `SETUP_ACTION_RUN_ROUTE`).
pub const SETUP_ACTION_RUN_PATH: &str = "/api/setup-actions/run";

/// The sentence each write ends with: who it acts as.
const AS_THE_PERSON: &str =
    "Acts as the person signed in (OAuth), with their permissions; an API key cannot.";

/// What a new monitor costs, as the website guided setup quotes it on OneUptime Cloud's Free
/// plan (#9995): said before the call, where Ask AI's card says it before the approval.
const FREE_PLAN_MONITOR_PRICE: &str = "On OneUptime Cloud's Free plan each new monitor is billed as you use it, at $1 a month, and details say so.";

/// One of them, as Node's `SETUP_TOOL_DEFINITIONS` describes it.
struct SetupTool {
    name: &'static str,
    title: &'static str,
    description: String,
    input_schema: Value,
    /// What it makes is published, or points OneUptime at an address outside it: open-world.
    open_world: bool,
}

fn definitions() -> Vec<SetupTool> {
    vec![
        SetupTool {
            name: "set_up_website_monitoring",
            title: "Set Up Website Monitoring",
            description: format!("Monitor a website or API address in one call, as the website guided setup does: a Website monitor (API with isApi) that opens an incident when the address does not answer or answers with an error, checked every 5 minutes (checkEveryMinutes) from the locations new monitors start with. The person owns it and is emailed when its status changes. An address a monitor checks already gets no second one. {FREE_PLAN_MONITOR_PRICE} {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "address": {
                        "type": "string",
                        "description": "'example.com' (https is added) or a URL such as 'https://api.example.com/health'.",
                    },
                    "isApi": {
                        "type": "boolean",
                        "description": "True for an API endpoint. Defaults to false.",
                    },
                    "checkEveryMinutes": {
                        "type": "number",
                        "description": "1, 2, 5, 10, 15, 30 or 60. Defaults to 5.",
                    },
                },
                "required": ["address"],
                "additionalProperties": false,
            }),
            open_world: true,
        },
        SetupTool {
            name: "set_up_monitor",
            title: "Set Up Monitor",
            description: format!("Create an SSL, TCP Port, Ping, Metric, or Log monitor with default criteria. A second identical call creates a uniquely numbered monitor if the name is taken. {FREE_PLAN_MONITOR_PRICE} {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["ssl", "port", "ping", "metric", "log"],
                        "description": "Monitor kind.",
                    },
                    "name": { "type": "string", "description": "Monitor name." },
                    "address": {
                        "type": "string",
                        "description": "Domain, URL, host, or IP (ssl, port, ping).",
                    },
                    "port": { "type": "number", "description": "TCP port 1-65535 (port)." },
                    "warningDays": {
                        "type": "number",
                        "description": "Days before expiry to warn, 1-365 (ssl, default 14).",
                    },
                    "metricName": { "type": "string", "description": "Metric name (metric)." },
                    "threshold": {
                        "type": "number",
                        "description": "Threshold value (metric) or log count (log).",
                    },
                    "operator": {
                        "type": "string",
                        "enum": [
                            "greater_than",
                            "greater_than_or_equal",
                            "less_than",
                            "less_than_or_equal",
                        ],
                        "description": "Metric threshold operator (default greater_than).",
                    },
                    "logSeverity": {
                        "type": "string",
                        "enum": ["Error", "Fatal", "Warning", "Information", "Debug", "Trace"],
                        "description": "Log severity (log).",
                    },
                    "logContains": { "type": "string", "description": "Log body substring (log)." },
                    "service": {
                        "type": "string",
                        "description": "Telemetry service name (metric, log).",
                    },
                    "checkEveryMinutes": {
                        "type": "number",
                        "description": "1, 2, 5, 10, 15, 30 or 60 (default 60 ssl, 5 other).",
                    },
                    "openIncident": {
                        "type": "boolean",
                        "description": "Open an incident instead of an alert (metric, log).",
                    },
                },
                "required": ["kind"],
                "additionalProperties": false,
            }),
            open_world: true,
        },
        SetupTool {
            name: "set_up_service_monitor",
            title: "Set Up Service Monitor",
            description: format!("Create one of the monitors the telemetry guided setup recommends for a service that sends telemetry, as its Recommendations tab makes it: errors (failing requests), slow_requests (p95 latency), exceptions (unhandled exceptions) or error_logs (a spike in error logs). It opens an alert for the team, never an incident on a status page. Call it once for each monitor. One that reads data the project does not send yet is refused, and so is one the service has already: a second identical call makes none. {FREE_PLAN_MONITOR_PRICE} {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "service": { "type": "string", "description": "The service, by its name." },
                    "monitor": {
                        "type": "string",
                        "enum": ["errors", "slow_requests", "exceptions", "error_logs"],
                        "description": "Which recommended monitor.",
                    },
                },
                "required": ["service", "monitor"],
                "additionalProperties": false,
            }),
            open_world: false,
        },
        SetupTool {
            name: "set_up_slo",
            title: "Set Up SLO",
            description: format!("Create an SLO with a target percentage and rolling window. A second identical call creates a uniquely numbered SLO if the name is taken. {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "SLO name." },
                    "sliType": {
                        "type": "string",
                        "enum": ["monitor_uptime", "request_success", "request_latency"],
                        "description": "SLI type.",
                    },
                    "targetPercentage": {
                        "type": "number",
                        "description": "Target %, > 0 and <= 100 (default 99.9).",
                    },
                    "windowDays": {
                        "type": "number",
                        "description": "Rolling window days, 1-365 (default 30).",
                    },
                    "monitors": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Monitor names or addresses (monitor_uptime).",
                    },
                    "services": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Service names (request_success, request_latency).",
                    },
                    "latencyThresholdMs": {
                        "type": "number",
                        "description": "Latency threshold ms, 1-3600000 (request_latency).",
                    },
                    "description": { "type": "string", "description": "Short description." },
                },
                "additionalProperties": false,
            }),
            open_world: false,
        },
        SetupTool {
            name: "publish_status_page",
            title: "Publish Status Page",
            description: format!("Publish a status page showing monitors, as the status page guided setup does: each monitor named, with its status, uptime and history. It is public as soon as it is created: anyone with its link sees it. Named after the project unless name is given. {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "At least two characters." },
                    "monitors": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Monitors, by name or address, in order.",
                    },
                },
                "required": ["monitors"],
                "additionalProperties": false,
            }),
            open_world: true,
        },
    ]
}

/// The setup tools this server runs, by name.
pub const SETUP_TOOL_NAMES: [&str; 5] = [
    "set_up_website_monitoring",
    "set_up_monitor",
    "set_up_service_monitor",
    "set_up_slo",
    "publish_status_page",
];

/// Whether this module runs the tool `name`.
pub fn is_setup_tool(name: &str) -> bool {
    SETUP_TOOL_NAMES.contains(&name)
}

/// The tools, as Node lists them (`generateWorkflowTools`): writes, open-world when what they
/// make is published or checks an address outside OneUptime.
pub fn setup_tool_descriptors() -> Vec<McpToolDescriptor> {
    definitions()
        .into_iter()
        .map(|tool| McpToolDescriptor {
            name: tool.name.to_owned(),
            description: tool.description,
            input_schema: tool.input_schema,
            annotations: ToolAnnotations {
                title: tool.title.to_owned(),
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: tool.open_world,
            },
            access: McpToolAccess::Write,
            operation: McpOperation::Custom,
            table_name: None,
            crud_api_path: None,
            required_permissions: Vec::new(),
            readable_columns: Vec::new(),
            is_analytics: false,
        })
        .collect()
}

/// Runs the tool `name`, or answers `None` when it is not this module's.
pub async fn run_setup_tool(
    api: Option<&dyn McpApiClient>,
    ctx: &ToolExecutionContext,
    name: &str,
    arguments: &Map<String, Value>,
) -> Option<Result<Value, McpToolFailure>> {
    if !is_setup_tool(name) {
        return None;
    }
    Some(handle_setup_tool(api, ctx, name, arguments).await)
}

/// What the tool answers for what the route made (`handleSetupTool`): the card's title and
/// details (what it does, what is missing), and the action's own words, which name the records
/// made.
fn setup_answer(name: &str, result: &Value) -> Value {
    let mut answer = Map::new();
    answer.insert("success".to_owned(), json!(true));
    answer.insert("operation".to_owned(), json!(name));
    if let Some(title) = result.get("title").and_then(Value::as_str) {
        answer.insert("made".to_owned(), json!(title));
    }
    answer.insert(
        "details".to_owned(),
        match result.get("details") {
            Some(Value::Array(details)) => Value::Array(details.clone()),
            _ => json!([]),
        },
    );
    answer.insert(
        "message".to_owned(),
        json!(result
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Done.")),
    );
    if let Some(record) = result.get("record").filter(|record| is_truthy(record)) {
        answer.insert("record".to_owned(), record.clone());
    }
    Value::Object(answer)
}

/// Whether JavaScript reads `value` as true.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

async fn handle_setup_tool(
    api: Option<&dyn McpApiClient>,
    ctx: &ToolExecutionContext,
    name: &str,
    arguments: &Map<String, Value>,
) -> Result<Value, McpToolFailure> {
    // Each of them makes something, as a person: a project API key is told so before anything
    // (`getApiKeyRefusal`), in the words the route says too.
    if !ctx.is_oauth {
        return Err(api_key_refusal(name).into());
    }
    let headers = credential_headers(ctx)?;
    let api = api.ok_or_else(|| {
        format!(
            "The '{name}' tool cannot run on this server: it has no API to set things up through. Nothing was set up."
        )
    })?;
    let response = api
        .post_json(
            SETUP_ACTION_RUN_PATH,
            json!({ "action": name, "arguments": arguments }),
            &headers,
        )
        .await?;
    if !response.is_success() {
        return Err(McpToolFailure::from_api(
            format!(
                "API request failed: {} - {}",
                response.status,
                response.error_message()
            ),
            response.status,
            response.body,
        ));
    }
    let result = match &response.body {
        Value::Object(_) => response.body.clone(),
        _ => json!({}),
    };
    Ok(setup_answer(name, &result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_made_is_said_in_the_cards_words() {
        let answer = setup_answer(
            "set_up_website_monitoring",
            &json!({
                "action": "set_up_website_monitoring",
                "title": "Set up monitoring for example.com",
                "details": ["A website monitor checks https://example.com every minute."],
                "message": "Created the Website monitor \"example.com\".",
                "record": { "type": "MonitorView", "params": { "monitorId": "m1" } },
            }),
        );
        assert_eq!(
            answer,
            json!({
                "success": true,
                "operation": "set_up_website_monitoring",
                "made": "Set up monitoring for example.com",
                "details": ["A website monitor checks https://example.com every minute."],
                "message": "Created the Website monitor \"example.com\".",
                "record": { "type": "MonitorView", "params": { "monitorId": "m1" } },
            })
        );
        assert_eq!(
            setup_answer("set_up_slo", &json!({})),
            json!({ "success": true, "operation": "set_up_slo", "details": [], "message": "Done." })
        );
    }

    #[test]
    fn the_tools_are_described_as_node_described_them() {
        let tools = setup_tool_descriptors();
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, SETUP_TOOL_NAMES);
        for tool in &tools {
            assert_eq!(tool.access, McpToolAccess::Write, "{}", tool.name);
            assert!(tool.is_mutating(), "{}", tool.name);
            assert!(tool.description.ends_with(AS_THE_PERSON), "{}", tool.name);
            assert_eq!(tool.input_schema["additionalProperties"], json!(false));
        }
        let open_world: Vec<&str> = tools
            .iter()
            .filter(|tool| tool.annotations.open_world_hint)
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(
            open_world,
            [
                "set_up_website_monitoring",
                "set_up_monitor",
                "publish_status_page"
            ]
        );
    }

    #[test]
    fn a_project_api_key_is_told_it_is_not_a_person() {
        assert!(api_key_refusal("set_up_monitor").starts_with(
            "set_up_monitor acts as the person signed in to OneUptime, as Ask AI's setup actions do"
        ));
    }
}
