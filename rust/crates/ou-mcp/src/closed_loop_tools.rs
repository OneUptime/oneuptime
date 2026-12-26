//! The closed-loop tools of Node's MCP server (`ClosedLoopTools`) that this server runs (#14465,
//! #14784): `record_deployment`, which records a deployment or another change as a change event
//! of the caller's project - the marker deploy regressions and incidents are lined up against -
//! `list_ai_insights`, which lists OneUptime AI's insights as far as the caller may read them
//! and the AI runs that triaged and fixed them, `list_code_tasks`, which lists what people and
//! OneUptime asked AI to do in the code of the repositories the caller may read, as Code lists
//! it, and `list_auto_remediation_suggestions`, which
//! lists the fixes OneUptime AI proposed for the incidents and alerts the caller sees, and
//! `confirm_or_dismiss_insight`, which records whether an insight the caller may read was real,
//! and `start_code_task`, which asks AI to work in a repository's code as Code's request box
//! does, held to what asking there is held to.
//!
//! As in Node, a tool runs as its caller - a project's API key, or a client signed in to a
//! project with read and write access - and in that project alone: never as the Master API Key,
//! never across projects, never blocked (`resolveClosedLoopContext`,
//! `assertScopedClosedLoopContext`). The service a change is of is looked up through `PgService`
//! with the caller's permissions (`ServiceService.findOneBy`), and the change event is created
//! through the change events' API route as the caller (`ChangeEventService.create`), so what a
//! caller may record, and of which services, is decided where the API's own creates are. A
//! refusal carries the status code Node gave it (`OneUptimeApiError`); one met on the way - a
//! permission the caller lacks, a route that refused - is told as Node's `mapErrorToApiError`
//! told it: its words redacted, a refused permission a 403.
//!
//! The arguments reach a tool as this server parses them: with their keys in sorted order. So the
//! 50 attributes kept of more are the first 50 in that order, where Node kept the first 50 sent;
//! and `Unexpected argument(s)` names what it refuses in that order.

use chrono::{DateTime, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::{RedactionOptions, ToolResultSerializer};
use ou_base_api::AuthResolver;
use ou_db_ch::change_events::{
    change_event_attr, DEFAULT_CHANGE_EVENT_TYPE, MAX_CHANGE_EVENT_AGE_IN_DAYS,
    MAX_CHANGE_EVENT_ATTRIBUTES, MAX_CHANGE_EVENT_DESCRIPTION_LENGTH,
    MAX_CHANGE_EVENT_FUTURE_SKEW_IN_MINUTES, MAX_CHANGE_EVENT_TITLE_LENGTH,
    MAX_CHANGE_EVENT_TOP_LEVEL_FIELD_LENGTH, MAX_CHANGE_EVENT_TYPE_LENGTH,
    RESERVED_CHANGE_ATTRIBUTE_PREFIX,
};
use ou_db_ch::format_clickhouse_datetime64;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{find_table, PgService};
use ou_sandbox::js::date as js_date;
use ou_sandbox::js::utf16::utf16_slice;
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::ai_outcomes::McpAiOutcomes;
use crate::api_client::{McpApiClient, McpApiResponse};
use crate::caller::{
    encode_uri_component, js_trim, parse_node_uuid, refusal, resolve_caller, status_of, ToolCaller,
    ToolFamily,
};
use crate::catalog::{
    not_run_message, McpOperation, McpToolAccess, McpToolDescriptor, McpToolFailure,
    ToolAnnotations, ToolExecutionContext,
};
use crate::workflow_runs::McpWorkflowRuns;

pub use crate::caller::READ_ONLY_CONNECTION_REFUSAL;

/// `record_deployment`: records a deployment or change marker (`handleRecordDeployment`).
mod actions;
mod insights;
#[cfg(test)]
mod tests;

use actions::{
    production_verdict_input_schema, start_code_task_input_schema, trigger_runbook_input_schema,
    trigger_workflow_input_schema, watch_pull_request_input_schema,
};
pub use actions::{
    GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME, PRODUCTION_VERDICT_ROUTE,
    START_CODE_TASK_TOOL_NAME, TRIGGER_RUNBOOK_TOOL_NAME, TRIGGER_WORKFLOW_TOOL_NAME,
    WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME, WATCH_PULL_REQUEST_ROUTE,
};
use insights::{
    confirm_or_dismiss_insight_input_schema, get_ai_outcomes_input_schema,
    list_ai_insights_input_schema, list_code_tasks_input_schema, list_suggestions_input_schema,
    read_required_uuid, redact_text, INSIGHT_NOT_FOUND, INSIGHT_RUN_KEYS,
    MAX_SUMMARY_SNIPPET_LENGTH,
};
pub use insights::{
    CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME, GET_AI_OUTCOMES_TOOL_NAME, LIST_AI_INSIGHTS_TOOL_NAME,
    LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME, LIST_CODE_TASKS_TOOL_NAME,
};

pub const RECORD_DEPLOYMENT_TOOL_NAME: &str = "record_deployment";

/// The kinds of change `record_deployment` records (`ALLOWED_RECORD_CHANGE_EVENT_TYPES`).
pub const RECORD_CHANGE_EVENT_TYPES: [&str; 6] = [
    "deployment",
    "config-change",
    "scaling",
    "rollback",
    "feature-flag",
    "custom",
];

/// The closed-loop tools, in the words of a refusal (`resolveClosedLoopContext`,
/// `assertScopedClosedLoopContext`).
const FAMILY: ToolFamily = ToolFamily {
    tools: "closed-loop MCP tools",
    subject: "Closed-loop MCP tools",
    makes_changes: true,
};

/// The same, for a closed-loop tool that reads (`resolveClosedLoopContext(credential, "read")`):
/// a read-only credential runs it too.
const READ_FAMILY: ToolFamily = ToolFamily {
    makes_changes: false,
    ..FAMILY
};

/// The arguments `record_deployment` takes: its input schema's properties (`assertAllowedKeys`).
const RECORD_DEPLOYMENT_ARGUMENTS: [&str; 14] = [
    "title",
    "eventType",
    "serviceId",
    "serviceName",
    "version",
    "previousVersion",
    "commitSha",
    "branch",
    "repositoryUrl",
    "pullRequest",
    "environment",
    "description",
    "time",
    "attributes",
];

/// The change events' table: its API route is where a recorded change is created.
const CHANGE_EVENT_TABLE: &str = "ChangeEventV1";

/// The `primaryEntityType` of a change of a service (`ServiceType.OpenTelemetry`).
const SERVICE_ENTITY_TYPE: &str = "OpenTelemetry";

/// What a change recorded through a tool says it came from (`ChangeEventSource.Api`).
const API_SOURCE: &str = "api";

/// The attribute a change names the service it is of with, when no service of the project is
/// that one (`service.name`).
const SERVICE_NAME_ATTRIBUTE: &str = "service.name";

/// The top-level fields a change event's attributes are filled from when they do not say
/// (`CHANGE_EVENT_TOP_LEVEL_FIELDS`): the first of a row's fields that has a value.
const TOP_LEVEL_FIELDS: [(&[&str], &str); 7] = [
    (&["version"], change_event_attr::SERVICE_VERSION),
    (&["previousVersion"], change_event_attr::PREVIOUS_VERSION),
    (
        &["commit", "commitSha", "sha"],
        change_event_attr::COMMIT_SHA,
    ),
    (
        &["repository", "repositoryUrl"],
        change_event_attr::REPOSITORY_URL,
    ),
    (&["branch"], change_event_attr::BRANCH),
    (&["pullRequest"], change_event_attr::PULL_REQUEST),
    (&["environment"], change_event_attr::ENVIRONMENT),
];

/// Milliseconds in a day and in a minute.
const MS_PER_DAY: f64 = 86_400_000.0;
const MS_PER_MINUTE: f64 = 60_000.0;

/// Whether `name` is a closed-loop tool this server runs.
pub fn is_closed_loop_tool(name: &str) -> bool {
    matches!(
        name,
        RECORD_DEPLOYMENT_TOOL_NAME
            | LIST_AI_INSIGHTS_TOOL_NAME
            | LIST_CODE_TASKS_TOOL_NAME
            | LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME
            | CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME
            | START_CODE_TASK_TOOL_NAME
            | GET_AI_OUTCOMES_TOOL_NAME
            | TRIGGER_RUNBOOK_TOOL_NAME
            | TRIGGER_WORKFLOW_TOOL_NAME
            | GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME
            | WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME
    )
}

/// The closed-loop tools this server offers, as Node's `CLOSED_LOOP_TOOL_SPECS` describe them.
pub fn closed_loop_tool_descriptors() -> Vec<McpToolDescriptor> {
    vec![McpToolDescriptor {
        name: LIST_AI_INSIGHTS_TOOL_NAME.to_owned(),
        description: "List proactive AI Insights findings (deploy regressions, exceptions, latency, drift) or fetch one insight by insightId with evidence and triage summary.".to_owned(),
        input_schema: list_ai_insights_input_schema(),
        // `readOnlyToolAnnotations({ idempotent: true })`.
        annotations: ToolAnnotations {
            title: "List AI Insights".to_owned(),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
        access: McpToolAccess::Read,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }, McpToolDescriptor {
        name: LIST_CODE_TASKS_TOOL_NAME.to_owned(),
        description: "List AI Code Task threads across readable repositories (or one repositoryId) with state, PR links, and diff stats.".to_owned(),
        input_schema: list_code_tasks_input_schema(),
        // `readOnlyToolAnnotations({ idempotent: true })`.
        annotations: ToolAnnotations {
            title: "List Code Tasks".to_owned(),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
        access: McpToolAccess::Read,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }, McpToolDescriptor {
        name: LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME.to_owned(),
        description: "List AI Auto-Remediation suggestions, proposed runbooks, command plans, and verification outcomes for visible incidents and alerts.".to_owned(),
        input_schema: list_suggestions_input_schema(),
        // `readOnlyToolAnnotations({ idempotent: true })`.
        annotations: ToolAnnotations {
            title: "List Auto-Remediation Suggestions".to_owned(),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
        access: McpToolAccess::Read,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }, McpToolDescriptor {
        name: GET_AI_OUTCOMES_TOOL_NAME.to_owned(),
        description: "Read 12-week AI Results metrics (pages avoided, verified fixes, confirmed root causes, PR verdicts), or drill into one part and outcome.".to_owned(),
        input_schema: get_ai_outcomes_input_schema(),
        // `readOnlyToolAnnotations({ idempotent: true })`.
        annotations: ToolAnnotations {
            title: "Get AI Outcomes".to_owned(),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
        access: McpToolAccess::Read,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }, McpToolDescriptor {
        name: GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME.to_owned(),
        description: "Poll live production verification status (NotStarted, WaitingForDeploy, Watching, Verified, Regressed, Unverifiable), deploy details, and verdict summary for a tracked pull request.".to_owned(),
        input_schema: production_verdict_input_schema(),
        // `readOnlyToolAnnotations({ idempotent: true })`.
        annotations: ToolAnnotations {
            title: "Get Pull Request Production Verdict".to_owned(),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
        access: McpToolAccess::Read,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }, McpToolDescriptor {
        name: RECORD_DEPLOYMENT_TOOL_NAME.to_owned(),
        description: "Record a deployment or change event marker in OneUptime for deploy regression and incident correlation.".to_owned(),
        input_schema: record_deployment_input_schema(),
        // `writeToolAnnotations({ openWorld: false })`.
        annotations: ToolAnnotations {
            title: "Record Deployment".to_owned(),
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: false,
            open_world_hint: false,
        },
        access: McpToolAccess::Write,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }, McpToolDescriptor {
        name: TRIGGER_RUNBOOK_TOOL_NAME.to_owned(),
        description: "Start a Runbook execution in this project, optionally linked to an incident, alert, or maintenance event, with optional JSON inputs.".to_owned(),
        input_schema: trigger_runbook_input_schema(),
        // `writeToolAnnotations({ openWorld: true })`.
        annotations: ToolAnnotations {
            title: "Trigger Runbook".to_owned(),
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: false,
            open_world_hint: true,
        },
        access: McpToolAccess::Write,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }, McpToolDescriptor {
        name: TRIGGER_WORKFLOW_TOOL_NAME.to_owned(),
        description: "Schedule an immediate Workflow execution in this project with optional trigger data and dry-run mode.".to_owned(),
        input_schema: trigger_workflow_input_schema(),
        // `writeToolAnnotations({ openWorld: true })`.
        annotations: ToolAnnotations {
            title: "Trigger Workflow".to_owned(),
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: false,
            open_world_hint: true,
        },
        access: McpToolAccess::Write,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }, McpToolDescriptor {
        name: CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME.to_owned(),
        description: "Record a Confirmed or Dismissed verdict on an AI Insight. Dismissing closes the insight; confirming a dismissed insight reopens it.".to_owned(),
        input_schema: confirm_or_dismiss_insight_input_schema(),
        // `writeToolAnnotations({ idempotent: true, openWorld: false })`.
        annotations: ToolAnnotations {
            title: "Confirm or Dismiss AI Insight".to_owned(),
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: true,
            open_world_hint: false,
        },
        access: McpToolAccess::Write,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }, McpToolDescriptor {
        name: START_CODE_TASK_TOOL_NAME.to_owned(),
        description: "Start an AI Code Task in a connected repository to investigate or fix code and open a pull request. Checks CodeTaskAccess and Project.enableAi.".to_owned(),
        input_schema: start_code_task_input_schema(),
        // `writeToolAnnotations({ openWorld: true })`.
        annotations: ToolAnnotations {
            title: "Start Code Task".to_owned(),
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: false,
            open_world_hint: true,
        },
        access: McpToolAccess::Write,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }, McpToolDescriptor {
        name: WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME.to_owned(),
        description: "Register any GitHub/GitLab/Forgejo pull request for automated post-deploy production verification (exception, p99 latency, recurrence, telemetry, profile, log, metric, or deploy guardrails) and optional PR verdict comments.".to_owned(),
        input_schema: watch_pull_request_input_schema(),
        // `writeToolAnnotations({ idempotent: true, openWorld: true })`.
        annotations: ToolAnnotations {
            title: "Watch Pull Request in Production".to_owned(),
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: true,
            open_world_hint: true,
        },
        access: McpToolAccess::Write,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }]
}

fn record_deployment_input_schema() -> Value {
    let text = |description: &str| json!({ "type": "string", "description": description });
    json!({
        "type": "object",
        "properties": {
            "title": {
                "type": "string",
                "maxLength": MAX_CHANGE_EVENT_TITLE_LENGTH,
                "description": "Change title (defaults from version).",
            },
            "eventType": { "type": "string", "enum": RECORD_CHANGE_EVENT_TYPES },
            "serviceId": text("Service UUID."),
            "serviceName": text("Service name."),
            "version": text("Deployed version."),
            "previousVersion": text("Previous version."),
            "commitSha": text("Git commit SHA."),
            "branch": text("Git branch."),
            "repositoryUrl": text("Repository URL."),
            "pullRequest": text("PR number or URL."),
            "environment": text("Target environment."),
            "description": {
                "type": "string",
                "maxLength": MAX_CHANGE_EVENT_DESCRIPTION_LENGTH,
                "description": "Release notes or summary.",
            },
            "time": text("ISO 8601 time (default now)."),
            "attributes": {
                "type": "object",
                "description": "Extra tags (oneuptime.* ignored).",
                "additionalProperties": {
                    "anyOf": [{ "type": "string" }, { "type": "number" }, { "type": "boolean" }],
                },
            },
        },
        "additionalProperties": false,
    })
}

/// What the closed-loop tools run on.
#[derive(Clone, Copy)]
pub(crate) struct ClosedLoopTools<'a> {
    /// Where a tool reads records, as its caller.
    pub(crate) service: &'a PgService,
    /// Who the caller is.
    pub(crate) auth: Option<&'a dyn AuthResolver>,
    /// The server's routes, which a tool writes through as its caller.
    pub(crate) api: Option<&'a dyn McpApiClient>,
    /// The dashboard's address (`DashboardClientUrl`), which an answer links what it recorded to.
    pub(crate) dashboard_base_url: Option<&'a str>,
    /// The products this server switches off; all are on without it.
    pub(crate) products: Option<&'a ServerProducts>,
    /// The Code product, which `start_code_task` asks AI in a repository through; none on a
    /// server that does not serve Code's routes.
    pub(crate) code_tasks: Option<&'a CodeTaskApiState>,
    /// AI Results' readers, which `get_ai_outcomes` reads through; none on a server that does
    /// not serve AI Results.
    pub(crate) ai_outcomes: Option<&'a dyn McpAiOutcomes>,
    /// The workflow service's way of starting a run by hand, which `trigger_workflow` starts
    /// one through; none on a server that does not run workflows.
    pub(crate) workflow_runs: Option<&'a dyn McpWorkflowRuns>,
}

impl ClosedLoopTools<'_> {
    /// Runs the closed-loop tool `tool_name` (`executeClosedLoopTool`), or `None` when it is not
    /// one this server runs.
    pub(crate) async fn run(
        &self,
        tool_name: &str,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Option<Result<Value, McpToolFailure>> {
        match tool_name {
            RECORD_DEPLOYMENT_TOOL_NAME => Some(self.record_deployment(ctx, arguments).await),
            LIST_AI_INSIGHTS_TOOL_NAME => Some(self.list_ai_insights(ctx, arguments).await),
            LIST_CODE_TASKS_TOOL_NAME => Some(self.list_code_tasks(ctx, arguments).await),
            LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME => {
                Some(self.list_auto_remediation_suggestions(ctx, arguments).await)
            }
            CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME => {
                Some(self.confirm_or_dismiss_insight(ctx, arguments).await)
            }
            START_CODE_TASK_TOOL_NAME => Some(self.start_code_task(ctx, arguments).await),
            GET_AI_OUTCOMES_TOOL_NAME => Some(self.get_ai_outcomes(ctx, arguments).await),
            TRIGGER_RUNBOOK_TOOL_NAME => Some(self.trigger_runbook(ctx, arguments).await),
            TRIGGER_WORKFLOW_TOOL_NAME => Some(self.trigger_workflow(ctx, arguments).await),
            GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME => Some(
                self.get_pull_request_production_verdict(ctx, arguments)
                    .await,
            ),
            WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME => {
                Some(self.watch_pull_request_in_production(ctx, arguments).await)
            }
            _ => None,
        }
    }

    /// `record_deployment` (`handleRecordDeployment`).
    async fn record_deployment(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            RECORD_DEPLOYMENT_TOOL_NAME,
            &RECORD_DEPLOYMENT_ARGUMENTS,
            arguments,
        )?;
        let (Some(auth), Some(api)) = (self.auth, self.api) else {
            return Err(McpToolFailure::from(not_run_message(
                RECORD_DEPLOYMENT_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, FAMILY).await?;

        // `ServerProducts.assertRecordTableIsOn(ChangeEvent)`: change events are of no product,
        // so no product switched off refuses one (`closed_loop_tools` tests hold that).
        let event_type = read_optional_enum(arguments, "eventType", &RECORD_CHANGE_EVENT_TYPES)?
            .unwrap_or(DEFAULT_CHANGE_EVENT_TYPE);
        let service_id = read_optional_uuid(arguments, "serviceId")?;
        let service_name_arg = read_optional_string(arguments, "serviceName")?;
        let parsed = parse_change_event_entry(event_type, arguments).ok_or_else(|| {
            refusal(
                400,
                "Provide a non-empty 'title' (or 'version' for a deployment event).",
            )
        })?;

        let service = match (&service_id, &service_name_arg) {
            (Some(id), _) => Some(
                find_service(self.service, &caller, "_id", &id.to_string())
                    .await?
                    .ok_or_else(|| {
                        redacted_refusal(
                            404,
                            "Service not found (or you do not have access to it).",
                        )
                    })?,
            ),
            (None, Some(name)) => find_service(self.service, &caller, "name", name).await?,
            (None, None) => None,
        };

        let now = js_date::time_clip(Utc::now().timestamp_millis() as f64);
        let mut event_time = parsed.time.unwrap_or(now);
        let mut attributes = parsed.attributes;
        attributes.insert(change_event_attr::SOURCE.to_owned(), json!(API_SOURCE));
        if let (None, Some(name)) = (&service, &service_name_arg) {
            let named = attributes
                .get(SERVICE_NAME_ATTRIBUTE)
                .and_then(Value::as_str)
                .is_some_and(|named| !named.is_empty());
            if !named {
                attributes.insert(SERVICE_NAME_ATTRIBUTE.to_owned(), json!(name));
            }
        }
        // A change from more than a year ago, or more than an hour ahead, is recorded as made
        // now, with the time it was sent with beside it.
        let age_in_days = ((now - event_time) / MS_PER_DAY).trunc();
        let future_skew_in_minutes = (event_time - now) / MS_PER_MINUTE;
        if age_in_days > MAX_CHANGE_EVENT_AGE_IN_DAYS as f64
            || future_skew_in_minutes > MAX_CHANGE_EVENT_FUTURE_SKEW_IN_MINUTES as f64
        {
            if let Some(sent) = parsed.time {
                attributes.insert(
                    change_event_attr::ORIGINAL_TIME.to_owned(),
                    json!(js_date::display_string(sent)),
                );
            }
            event_time = now;
        }
        let mut attribute_keys: Vec<&String> = attributes.keys().collect();
        attribute_keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));

        let id = Uuid::now_v7().to_string();
        let time = DateTime::<Utc>::from_timestamp_millis(event_time as i64)
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let mut data = Map::new();
        data.insert("_id".to_owned(), json!(id));
        data.insert("projectId".to_owned(), json!(caller.project_id));
        if let Some(service) = &service {
            data.insert("primaryEntityId".to_owned(), json!(service.id));
            data.insert("primaryEntityType".to_owned(), json!(SERVICE_ENTITY_TYPE));
        }
        data.insert("time".to_owned(), json!(format_clickhouse_datetime64(time)));
        data.insert("eventType".to_owned(), json!(parsed.event_type));
        data.insert("title".to_owned(), json!(parsed.title));
        data.insert("description".to_owned(), json!(parsed.description));
        data.insert("attributes".to_owned(), Value::Object(attributes.clone()));
        data.insert("attributeKeys".to_owned(), json!(attribute_keys));
        let created = create_change_event(api, &caller, data).await?;
        let change_event_id = created
            .get("_id")
            .and_then(|id| id.get("value").or(Some(id)))
            .and_then(Value::as_str)
            .map_or(id, str::to_owned);

        let title = ToolResultSerializer::redact_and_omit_embedded_data(
            &parsed.title,
            RedactionOptions::default(),
        );
        let sub_path = match &service {
            Some(service) => format!("service/{}", encode_uri_component(&service.id)),
            None => "metrics".to_owned(),
        };
        let mut citation = Map::new();
        citation.insert(
            "label".to_owned(),
            json!(format!("Recorded {}: {}", parsed.event_type, title.text)),
        );
        if let Some(url) = dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        let service_name = service
            .as_ref()
            .and_then(|service| service.name.clone())
            .filter(|name| !name.is_empty())
            .or(service_name_arg);
        Ok(json!({
            "success": true,
            "tool": RECORD_DEPLOYMENT_TOOL_NAME,
            "changeEventId": change_event_id,
            "eventType": parsed.event_type,
            "title": title.text,
            "time": js_date::iso_string(event_time),
            "serviceId": service.as_ref().map(|service| service.id.clone()),
            "serviceName": service_name,
            "serviceMatched": service.is_some(),
            "attributes": attributes,
            "redactionCount": title.redaction_count,
            "citation": citation,
        }))
    }
}

// ============================================================================
// Arguments (`assertAllowedKeys`, `readOptionalEnum`, `readOptionalUuid`, `readOptionalString`)
// ============================================================================

/// Refuses an argument the tool's input schema does not name.
fn assert_allowed_arguments(
    tool_name: &str,
    allowed: &[&str],
    arguments: &Map<String, Value>,
) -> Result<(), McpToolFailure> {
    let unknown: Vec<&str> = arguments
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    Err(refusal(
        400,
        format!(
            "Unexpected argument(s) for '{tool_name}': {}.",
            unknown.join(", ")
        ),
    ))
}

/// One of `allowed`, matched without case or surrounding space; none for an absent, `null` or
/// empty argument.
fn read_optional_enum(
    arguments: &Map<String, Value>,
    key: &str,
    allowed: &[&'static str],
) -> Result<Option<&'static str>, McpToolFailure> {
    let raw = match arguments.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(raw)) if raw.is_empty() => return Ok(None),
        Some(Value::String(raw)) => raw,
        Some(_) => {
            return Err(refusal(
                400,
                format!("'{key}' must be one of: {}.", allowed.join(", ")),
            ))
        }
    };
    let wanted = js_trim(raw).to_lowercase();
    allowed
        .iter()
        .find(|candidate| candidate.to_lowercase() == wanted)
        .map(|candidate| Some(*candidate))
        .ok_or_else(|| {
            refusal(
                400,
                format!(
                    "Invalid '{key}': \"{raw}\". Expected one of: {}.",
                    allowed.join(", ")
                ),
            )
        })
}

/// A UUID; none for an absent, `null` or empty argument.
fn read_optional_uuid(
    arguments: &Map<String, Value>,
    key: &str,
) -> Result<Option<Uuid>, McpToolFailure> {
    match arguments.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(raw)) if raw.is_empty() => Some(None),
        Some(Value::String(raw)) => parse_node_uuid(js_trim(raw)).map(Some),
        Some(_) => None,
    }
    .ok_or_else(|| {
        refusal(
            400,
            format!("'{key}' must be a valid UUID like \"550e8400-e29b-41d4-a716-446655440000\"."),
        )
    })
}

/// A string, trimmed; none for an absent or `null` argument, or one that is blank.
fn read_optional_string(
    arguments: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, McpToolFailure> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => {
            let trimmed = js_trim(raw);
            Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
        }
        Some(_) => Err(refusal(400, format!("'{key}' must be a string."))),
    }
}

// ============================================================================
// The change (`parseChangeEventIngestEntry`)
// ============================================================================

/// A change event as `parseChangeEventIngestEntry` reads one (`ParsedChangeEventEntry`).
#[derive(Debug, Clone, PartialEq)]
struct ParsedChange {
    /// When it happened, in milliseconds since 1970; none when it was not said, or not as a date.
    time: Option<f64>,
    event_type: String,
    title: String,
    description: String,
    attributes: Map<String, Value>,
}

/// The change `record_deployment`'s arguments describe, of `event_type`; none when it has no
/// title, nor a version to make a deployment's of.
fn parse_change_event_entry(
    event_type: &str,
    arguments: &Map<String, Value>,
) -> Option<ParsedChange> {
    let given = |key: &str| arguments.get(key).filter(|value| !value.is_null());
    let event_type = match js_trim(event_type) {
        "" => DEFAULT_CHANGE_EVENT_TYPE.to_owned(),
        trimmed => utf16_slice(&trimmed.to_lowercase(), 0, MAX_CHANGE_EVENT_TYPE_LENGTH),
    };

    let raw_title = given("title");
    let mut title = match raw_title {
        Some(Value::String(raw)) => utf16_slice(js_trim(raw), 0, MAX_CHANGE_EVENT_TITLE_LENGTH),
        _ => String::new(),
    };
    if title.is_empty() && raw_title.is_none() {
        let version = top_level_field(arguments, &["version"]);
        if !version.is_empty() && event_type == DEFAULT_CHANGE_EVENT_TYPE {
            title = utf16_slice(
                &format!("Deploy {version}"),
                0,
                MAX_CHANGE_EVENT_TITLE_LENGTH,
            );
        }
    }
    if title.is_empty() {
        return None;
    }

    let description = match arguments.get("description") {
        Some(Value::String(raw)) => {
            utf16_slice(js_trim(raw), 0, MAX_CHANGE_EVENT_DESCRIPTION_LENGTH)
        }
        _ => String::new(),
    };

    let mut attributes = Map::new();
    if let Some(Value::Object(raw)) = arguments.get("attributes") {
        for (key, value) in raw {
            let trimmed = js_trim(key);
            if trimmed.is_empty() || trimmed.starts_with(RESERVED_CHANGE_ATTRIBUTE_PREFIX) {
                continue;
            }
            if attributes.len() >= MAX_CHANGE_EVENT_ATTRIBUTES {
                break;
            }
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number_to_js_string(js_number(number)),
                Value::Bool(flag) => flag.to_string(),
                _ => continue,
            };
            attributes.insert(key.clone(), Value::String(text));
        }
    }
    for (fields, attribute) in TOP_LEVEL_FIELDS {
        if attributes.contains_key(attribute) {
            continue;
        }
        let value = top_level_field(arguments, fields);
        if !value.is_empty() {
            attributes.insert(attribute.to_owned(), Value::String(value));
        }
    }

    Some(ParsedChange {
        time: entry_time(given("time")),
        event_type,
        title,
        description,
        attributes,
    })
}

/// The first of `fields` with a value (`readTopLevelField`): a string that is not blank,
/// trimmed and cut at 1,000 characters, or a number as JavaScript writes it; empty for none.
fn top_level_field(arguments: &Map<String, Value>, fields: &[&str]) -> String {
    for field in fields {
        match arguments.get(*field) {
            Some(Value::String(raw)) if !js_trim(raw).is_empty() => {
                return utf16_slice(js_trim(raw), 0, MAX_CHANGE_EVENT_TOP_LEVEL_FIELD_LENGTH);
            }
            Some(Value::Number(number)) if js_number(number).is_finite() => {
                return number_to_js_string(js_number(number));
            }
            _ => {}
        }
    }
    String::new()
}

/// When a change happened (`parseEntryTime`): a number of seconds (below 10^12) or of
/// milliseconds since 1970, or a date as `new Date(text)` reads it; none for anything else, or a
/// date that is none.
fn entry_time(value: Option<&Value>) -> Option<f64> {
    let time = match value? {
        Value::Number(number) => {
            let number = js_number(number);
            if !number.is_finite() {
                return None;
            }
            js_date::time_clip(if number < 1e12 {
                number * 1000.0
            } else {
                number
            })
        }
        Value::String(text) if !js_trim(text).is_empty() => js_date::parse(text),
        _ => return None,
    };
    (!time.is_nan()).then_some(time)
}

/// A JSON number as JavaScript reads it: a double.
fn js_number(number: &serde_json::Number) -> f64 {
    number.as_f64().unwrap_or(f64::NAN)
}

// ============================================================================
// The service, the write and the answer
// ============================================================================

/// A service of the caller's project.
struct FoundService {
    id: String,
    name: Option<String>,
}

/// The service of the caller's project whose `column` is `value`, as the caller may read it
/// (`ServiceService.findOneBy` with the caller's props); none when there is none it may.
async fn find_service(
    service: &PgService,
    caller: &ToolCaller,
    column: &str,
    value: &str,
) -> Result<Option<FoundService>, McpToolFailure> {
    let table = find_table("Service")
        .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
    let query = Map::from_iter([
        (column.to_owned(), json!(value)),
        ("projectId".to_owned(), json!(caller.project_id)),
    ]);
    let select = Map::from_iter([
        ("_id".to_owned(), json!(true)),
        ("name".to_owned(), json!(true)),
    ]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &caller.props,
            false,
        )
        .await
        .map_err(|error| redacted_refusal(status_of(&error), &error.to_string()))?;
    Ok(found.rows.into_iter().next().and_then(|row| {
        Some(FoundService {
            id: row.get("_id")?.as_str()?.to_owned(),
            name: row.get("name").and_then(Value::as_str).map(str::to_owned),
        })
    }))
}

/// Creates the change event `data` through the change events' route as the caller
/// (`ChangeEventService.create`), and answers with what it created.
async fn create_change_event(
    api: &dyn McpApiClient,
    caller: &ToolCaller,
    data: Map<String, Value>,
) -> Result<Value, McpToolFailure> {
    let crud_path = ou_schema_ir::find_ch_table(CHANGE_EVENT_TABLE)
        .and_then(|table| table.crud_api_path)
        .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
    let response = api
        .post_json(
            &format!("/api{crud_path}"),
            json!({ "data": data }),
            &caller.headers,
        )
        .await
        .map_err(|error| redacted_refusal(500, &error))?;
    if response.is_success() {
        return Ok(response.body);
    }
    Err(route_refusal(&response))
}

/// What a route refused, as `mapErrorToApiError` tells what the service threw: the route
/// answers a refused permission with OneUptime's 422, which a closed-loop tool tells as a 403
/// (`NotAuthorizedException`).
fn route_refusal(response: &McpApiResponse) -> McpToolFailure {
    let status = if response.status == 422 {
        403
    } else {
        response.status
    };
    redacted_refusal(status, &response.error_message())
}

/// A link to `sub_path` of the project's dashboard (`buildDashboardUrl`); none without a
/// dashboard address.
fn dashboard_url(base: Option<&str>, project_id: &str, sub_path: &str) -> Option<String> {
    let base = js_trim(base?).trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    Some(format!(
        "{base}/{}/{}",
        encode_uri_component(project_id),
        sub_path.trim_start_matches('/')
    ))
}

// ============================================================================
// Refusals
// ============================================================================

/// A refusal met while running, as `mapErrorToApiError` tells one: its words redacted.
fn redacted_refusal(status: u16, message: &str) -> McpToolFailure {
    let message = if message.is_empty() {
        "Closed-loop tool execution failed."
    } else {
        message
    };
    refusal(
        status,
        ToolResultSerializer::redact_and_omit_embedded_data(message, RedactionOptions::default())
            .text,
    )
}
