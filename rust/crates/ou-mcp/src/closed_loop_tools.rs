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
use ou_ai::code_task::task_list::{
    read_task_list, read_task_search, TaskList, TaskListRepositories, TaskListRequest, ALL_TASKS,
    TASK_LIST_FILTERS,
};
use ou_ai::code_task::{read_task_branch, read_task_message, CodeTaskApiState};
use ou_ai::{
    AiInsightAction, AiPipelineStore, PgAiPipelinesStore, RedactionOptions, ToolResultSerializer,
};
use ou_base_api::AuthResolver;
use ou_db_ch::change_events::{
    change_event_attr, DEFAULT_CHANGE_EVENT_TYPE, MAX_CHANGE_EVENT_AGE_IN_DAYS,
    MAX_CHANGE_EVENT_ATTRIBUTES, MAX_CHANGE_EVENT_DESCRIPTION_LENGTH,
    MAX_CHANGE_EVENT_FUTURE_SKEW_IN_MINUTES, MAX_CHANGE_EVENT_TITLE_LENGTH,
    MAX_CHANGE_EVENT_TOP_LEVEL_FIELD_LENGTH, MAX_CHANGE_EVENT_TYPE_LENGTH,
    RESERVED_CHANGE_ATTRIBUTE_PREFIX,
};
use ou_db_ch::format_clickhouse_datetime64;
use ou_db_pg::ai_run_privacy::{AiRunCondition, AiRunReader};
use ou_db_pg::server_products::{product_off_message, ProductKey, ServerProducts};
use ou_db_pg::{
    find_table, CountBy, DbError, FindBy, InteractionProps, PgRow, PgService, ScopePredicate,
};
use ou_model_hooks::cloud_cost_report::holds_any_of;
use ou_sandbox::js::date as js_date;
use ou_sandbox::js::utf16::{utf16_len, utf16_slice};
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::ai_outcomes::{AiOutcomeRecordsAsk, AiOutcomesReadError, McpAiOutcomes};
use crate::api_client::{McpApiClient, McpApiResponse};
use crate::caller::{
    encode_uri_component, js_trim, parse_node_uuid, refusal, resolve_caller, status_of, ToolCaller,
    ToolFamily,
};
use crate::catalog::{
    not_run_message, McpOperation, McpToolAccess, McpToolDescriptor, McpToolFailure,
    ToolAnnotations, ToolExecutionContext,
};
use crate::telemetry_tools::credential_headers;
use crate::workflow_runs::{McpWorkflowRuns, WorkflowRunAsk};

pub use crate::caller::READ_ONLY_CONNECTION_REFUSAL;

/// `record_deployment`: records a deployment or change marker (`handleRecordDeployment`).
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
// `list_ai_insights` (`handleListAiInsights`)
// ============================================================================

/// `list_ai_insights`: lists OneUptime AI's insights, or reads one with its evidence.
pub const LIST_AI_INSIGHTS_TOOL_NAME: &str = "list_ai_insights";

/// The arguments `list_ai_insights` takes: its input schema's properties.
const LIST_AI_INSIGHTS_ARGUMENTS: [&str; 9] = [
    "insightId",
    "status",
    "severity",
    "insightType",
    "humanVerdict",
    "serviceId",
    "lookbackDays",
    "limit",
    "skip",
];

/// How many rows a list reads when none is asked, and at most, and how far it pages
/// (`DEFAULT_LIST_LIMIT`, `MAX_LIST_LIMIT`, `MAX_LIST_SKIP`).
const DEFAULT_LIST_LIMIT: i64 = 20;
const MAX_LIST_LIMIT: i64 = 50;
const MAX_LIST_SKIP: i64 = 1000;

/// How long a markdown field, a summary in a list and a JSON value may be
/// (`MAX_MARKDOWN_FIELD_LENGTH`, `MAX_SUMMARY_SNIPPET_LENGTH`, `MAX_PLAN_JSON_LENGTH`).
const MAX_MARKDOWN_FIELD_LENGTH: usize = 8000;
const MAX_SUMMARY_SNIPPET_LENGTH: usize = 600;
const MAX_PLAN_JSON_LENGTH: usize = 8000;

/// `AIInsightStatus`, `AIInsightSeverity`, `AIInsightType` and `AIInsightHumanVerdict`, in
/// Node's order.
const INSIGHT_STATUSES: [&str; 5] = [
    "Detected",
    "ActionRequired",
    "FixOpened",
    "Resolved",
    "Dismissed",
];
const INSIGHT_SEVERITIES: [&str; 3] = ["High", "Medium", "Low"];
const INSIGHT_TYPES: [&str; 26] = [
    "NewException",
    "ExceptionSpike",
    "ErrorLogSpike",
    "TraceLatencyRegression",
    "MetricDrift",
    "DataDrift",
    "DeployRegression",
    "FeatureFlagRegression",
    "ProfileHotspot",
    "TraceSlowOperation",
    "TraceFailingOperation",
    "TraceMissingTracing",
    "ExceptionMissingStackTrace",
    "LogErrorPattern",
    "LogMissingLogging",
    "LogNoisyPattern",
    "MetricHighCardinality",
    "MetricHistogramBuckets",
    "MetricMissingMetrics",
    "MetricMissingRequestMetrics",
    "LlmBadAnswerSpike",
    "LlmToolLoop",
    "LlmCostRegression",
    "RumFrustrationSpike",
    "RumWebVitalsRegression",
    "ProductFunnelDrop",
];
const INSIGHT_VERDICTS: [&str; 2] = ["Confirmed", "Dismissed"];

/// The columns an insight's AI runs are named by: its triage's and its fix's.
const INSIGHT_RUN_KEYS: [&str; 2] = ["triageAiRunId", "fixAiRunId"];

fn list_ai_insights_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "insightId": { "type": "string", "description": "Insight UUID for full detail." },
            "status": { "type": "string", "enum": INSIGHT_STATUSES },
            "severity": { "type": "string", "enum": INSIGHT_SEVERITIES },
            "insightType": { "type": "string", "enum": INSIGHT_TYPES },
            "humanVerdict": { "type": "string", "enum": INSIGHT_VERDICTS },
            "serviceId": { "type": "string", "description": "Service UUID." },
            "lookbackDays": {
                "type": "number",
                "minimum": 1,
                "maximum": 90,
                "description": "Lookback days (default 30).",
            },
            "limit": {
                "type": "number",
                "minimum": 1,
                "maximum": MAX_LIST_LIMIT,
                "description": "Max results (default 20).",
            },
            "skip": {
                "type": "number",
                "minimum": 0,
                "maximum": MAX_LIST_SKIP,
                "description": "Pagination offset.",
            },
        },
        "additionalProperties": false,
    })
}

/// A whole number between `min` and `max`, `default` when none is sent (`readBoundedInt`).
fn read_bounded_int(
    raw: Option<&Value>,
    default: i64,
    min: i64,
    max: i64,
) -> Result<i64, McpToolFailure> {
    let number = match raw {
        None | Some(Value::Null) => return Ok(default),
        Some(Value::Number(number)) => number.as_f64().filter(|number| number.is_finite()),
        Some(_) => None,
    }
    .ok_or_else(|| refusal(400, "Numeric pagination parameter is invalid."))?;
    Ok((number.floor() as i64).clamp(min, max))
}

/// Text redacted, and held to `max` characters with an ellipsis (`redactText`).
struct Redacted {
    text: String,
    count: usize,
    is_cut: bool,
}

fn redact_text(raw: Option<&str>, max: Option<usize>) -> Redacted {
    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
        return Redacted {
            text: String::new(),
            count: 0,
            is_cut: false,
        };
    };
    let redacted =
        ToolResultSerializer::redact_and_omit_embedded_data(raw, RedactionOptions::default());
    match max.filter(|max| utf16_len(&redacted.text) > *max) {
        Some(max) => Redacted {
            text: format!(
                "{}\u{2026}",
                utf16_slice(&redacted.text, 0, max - 1).trim_end()
            ),
            count: redacted.redaction_count,
            is_cut: true,
        },
        None => Redacted {
            text: redacted.text,
            count: redacted.redaction_count,
            is_cut: false,
        },
    }
}

/// A JSON value redacted, and held to `max` characters as text (`redactOptionalJson`).
fn redact_optional_json(value: Option<&Value>, max: usize) -> (Option<Value>, usize, bool) {
    let Some(value) = value.filter(|value| value.is_object() || value.is_array()) else {
        return (None, 0, false);
    };
    let pass = ToolResultSerializer::redact_and_omit_embedded_data(
        &value.to_string(),
        RedactionOptions::default(),
    );
    if utf16_len(&pass.text) > max {
        let cut = format!("{}\u{2026}", utf16_slice(&pass.text, 0, max - 1).trim_end());
        return (Some(json!(cut)), pass.redaction_count, true);
    }
    let parsed = serde_json::from_str(&pass.text).unwrap_or_else(|_| json!(pass.text));
    (Some(parsed), pass.redaction_count, false)
}

/// A row's moment as `toISOString` writes it; `null` when it has none.
fn iso_of(row: &PgRow, column: &str) -> Value {
    let raw = match row.get(column) {
        Some(Value::Object(wrapped)) => wrapped.get("value"),
        other => other,
    };
    raw.and_then(Value::as_str)
        .map(js_date::parse)
        .and_then(js_date::iso_string)
        .map_or(Value::Null, Value::String)
}

/// A row's text; `null` when it has none, or an empty one (`value || null`).
fn text_or_null(row: &PgRow, column: &str) -> Value {
    match row.get(column) {
        Some(Value::String(text)) if !text.is_empty() => json!(text),
        Some(Value::Object(wrapped)) => wrapped
            .get("value")
            .filter(|value| value.as_str().is_some_and(|text| !text.is_empty()))
            .cloned()
            .unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

impl ClosedLoopTools<'_> {
    /// `list_ai_insights` (`handleListAiInsights`): the insights last seen in a window, the
    /// latest first, or one with its evidence - as the caller may read them, and none whose
    /// triage or fix is an AI run the caller may not read (`AIRunOutputReadFilter`).
    async fn list_ai_insights(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            LIST_AI_INSIGHTS_TOOL_NAME,
            &LIST_AI_INSIGHTS_ARGUMENTS,
            arguments,
        )?;
        let Some(auth) = self.auth else {
            return Err(McpToolFailure::from(not_run_message(
                LIST_AI_INSIGHTS_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, READ_FAMILY).await?;

        let insight_id = read_optional_uuid(arguments, "insightId")?;
        let status = read_optional_enum(arguments, "status", &INSIGHT_STATUSES)?;
        let severity = read_optional_enum(arguments, "severity", &INSIGHT_SEVERITIES)?;
        let insight_type = read_optional_enum(arguments, "insightType", &INSIGHT_TYPES)?;
        let verdict = read_optional_enum(arguments, "humanVerdict", &INSIGHT_VERDICTS)?;
        let service_id = read_optional_uuid(arguments, "serviceId")?;
        let lookback_days = read_bounded_int(arguments.get("lookbackDays"), 30, 1, 90)?;
        let limit = read_bounded_int(
            arguments.get("limit"),
            DEFAULT_LIST_LIMIT,
            1,
            MAX_LIST_LIMIT,
        )?;
        let skip = read_bounded_int(arguments.get("skip"), 0, 0, MAX_LIST_SKIP)?;

        let mut query = Map::from_iter([("projectId".to_owned(), json!(caller.project_id))]);
        match insight_id {
            Some(id) => {
                query.insert("_id".to_owned(), json!(id.to_string()));
            }
            None => {
                let end = Utc::now();
                let start = end - chrono::Duration::days(lookback_days);
                query.insert(
                    "lastSeenAt".to_owned(),
                    json!({
                        "_type": "InBetween",
                        "startValue": { "_type": "DateTime", "value": start.to_rfc3339_opts(chrono::SecondsFormat::Millis, true) },
                        "endValue": { "_type": "DateTime", "value": end.to_rfc3339_opts(chrono::SecondsFormat::Millis, true) },
                    }),
                );
            }
        }
        for (column, value) in [
            ("status", status),
            ("severity", severity),
            ("insightType", insight_type),
            ("humanVerdict", verdict),
        ] {
            if let Some(value) = value {
                query.insert(column.to_owned(), json!(value));
            }
        }
        if let Some(service) = service_id {
            query.insert("telemetryServiceId".to_owned(), json!(service.to_string()));
        }

        // Besides the insight's own permissions, the AI runs that triaged or fixed it are read
        // only by whoever may read them (`AIRunOutputReadFilter.applyToRunKey`).
        let reader = AiRunReader::of(&caller.props);
        let narrowing: Vec<ScopePredicate> = match reader.reads_every_run {
            true => Vec::new(),
            false => INSIGHT_RUN_KEYS
                .iter()
                .map(|column| {
                    ScopePredicate::AiRun(AiRunCondition::NamesReadableRun {
                        column: (*column).to_owned(),
                        reader: reader.clone(),
                    })
                })
                .collect(),
        };
        let table = find_table("AIInsight")
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let mut select: Map<String, Value> = [
            "_id",
            "insightType",
            "status",
            "severity",
            "classification",
            "title",
            "serviceName",
            "telemetryServiceId",
            "telemetryExceptionId",
            "traceId",
            "metricName",
            "occurrenceCount",
            "firstSeenAt",
            "lastSeenAt",
            "triageAiRunId",
            "fixAiRunId",
            "triageSummaryMarkdown",
            "triageCompletedAt",
            "humanVerdict",
            "humanVerdictAt",
        ]
        .into_iter()
        .map(|column| (column.to_owned(), json!(true)))
        .collect();
        if insight_id.is_some() {
            select.insert("detailMarkdown".to_owned(), json!(true));
            select.insert("evidence".to_owned(), json!(true));
        }
        let (effective_skip, effective_limit) = match insight_id {
            Some(_) => (0, 1),
            None => (skip, limit),
        };
        let mut find = FindBy::new(query.clone(), caller.props.clone());
        find.select = Some(select);
        find.sort = Some(Map::from_iter([("lastSeenAt".to_owned(), json!("DESC"))]));
        find.skip = u64::try_from(effective_skip).unwrap_or(0);
        find.limit = u32::try_from(effective_limit).unwrap_or(1);
        find.narrowed_by = narrowing.clone();
        let mut count = CountBy::new(query, caller.props.clone());
        count.narrowed_by = narrowing;
        let (found, counted) = futures::join!(
            self.service.find_with(table, find),
            self.service.count_with(table, count, None, false),
        );
        let failed = |error: DbError| redacted_refusal(status_of(&error), &error.to_string());
        let rows = found.map_err(failed)?.rows;
        let total = counted.map_err(failed)?.count;

        let mut redaction_count = 0;
        let mut is_truncated = false;
        let insights: Vec<Value> = rows
            .iter()
            .map(|row| {
                let id = ou_db_pg::relation_id::read(row.get("_id").unwrap_or(&Value::Null))
                    .unwrap_or_default();
                let text = |column: &str| row.get(column).and_then(Value::as_str);
                let title = redact_text(text("title"), None);
                let service = redact_text(text("serviceName"), None);
                let metric = redact_text(text("metricName"), None);
                let triage = redact_text(
                    text("triageSummaryMarkdown"),
                    Some(match insight_id {
                        Some(_) => MAX_MARKDOWN_FIELD_LENGTH,
                        None => MAX_SUMMARY_SNIPPET_LENGTH,
                    }),
                );
                redaction_count += title.count + service.count + metric.count + triage.count;
                is_truncated |= triage.is_cut;
                let or_null = |text: String| match text.is_empty() {
                    true => Value::Null,
                    false => json!(text),
                };
                let id_of = |column: &str| {
                    row.get(column)
                        .and_then(ou_db_pg::relation_id::read)
                        .map_or(Value::Null, Value::String)
                };
                let mut item = Map::from_iter([
                    ("id".to_owned(), json!(id)),
                    ("title".to_owned(), json!(title.text)),
                    ("insightType".to_owned(), text_or_null(row, "insightType")),
                    ("status".to_owned(), text_or_null(row, "status")),
                    ("severity".to_owned(), text_or_null(row, "severity")),
                    (
                        "classification".to_owned(),
                        text_or_null(row, "classification"),
                    ),
                    ("humanVerdict".to_owned(), text_or_null(row, "humanVerdict")),
                    ("humanVerdictAt".to_owned(), iso_of(row, "humanVerdictAt")),
                    ("serviceId".to_owned(), id_of("telemetryServiceId")),
                    ("serviceName".to_owned(), or_null(service.text)),
                    (
                        "telemetryExceptionId".to_owned(),
                        id_of("telemetryExceptionId"),
                    ),
                    ("traceId".to_owned(), text_or_null(row, "traceId")),
                    ("metricName".to_owned(), or_null(metric.text)),
                    (
                        "occurrenceCount".to_owned(),
                        row.get("occurrenceCount")
                            .filter(|count| !count.is_null())
                            .cloned()
                            .unwrap_or(json!(1)),
                    ),
                    ("firstSeenAt".to_owned(), iso_of(row, "firstSeenAt")),
                    ("lastSeenAt".to_owned(), iso_of(row, "lastSeenAt")),
                    ("triageAiRunId".to_owned(), id_of("triageAiRunId")),
                    ("fixAiRunId".to_owned(), id_of("fixAiRunId")),
                    (
                        "triageCompletedAt".to_owned(),
                        iso_of(row, "triageCompletedAt"),
                    ),
                ]);
                if !triage.text.is_empty() {
                    item.insert("triageSummary".to_owned(), json!(triage.text));
                }
                if insight_id.is_some() {
                    let detail =
                        redact_text(text("detailMarkdown"), Some(MAX_MARKDOWN_FIELD_LENGTH));
                    redaction_count += detail.count;
                    is_truncated |= detail.is_cut;
                    if !detail.text.is_empty() {
                        item.insert("detailMarkdown".to_owned(), json!(detail.text));
                    }
                    let (evidence, count, is_cut) =
                        redact_optional_json(row.get("evidence"), MAX_PLAN_JSON_LENGTH);
                    redaction_count += count;
                    is_truncated |= is_cut;
                    if let Some(evidence) = evidence {
                        item.insert("evidence".to_owned(), evidence);
                    }
                }
                if !id.is_empty() {
                    let sub_path = format!("ai/insights/{}", encode_uri_component(&id));
                    if let Some(url) =
                        dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path)
                    {
                        item.insert("url".to_owned(), json!(url));
                    }
                }
                Value::Object(item)
            })
            .collect();

        let returned = insights.len();
        let sub_path = match insight_id {
            Some(id) => format!("ai/insights/{}", encode_uri_component(&id.to_string())),
            None => "ai/insights".to_owned(),
        };
        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(match insight_id {
                Some(id) => format!("AI Insight {id}"),
                None => format!("AI Insights ({returned} of {total})"),
            }),
        )]);
        if let Some(url) = dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        Ok(json!({
            "success": true,
            "tool": LIST_AI_INSIGHTS_TOOL_NAME,
            "returnedCount": returned,
            "totalCount": total,
            "skip": effective_skip,
            "limit": effective_limit,
            "hasMore": (effective_skip as u64) + (returned as u64) < total,
            "isTruncated": is_truncated,
            "redactionCount": redaction_count,
            "insights": insights,
            "citation": citation,
        }))
    }
}

// ============================================================================
// `list_code_tasks` (`handleListCodeTasks`)
// ============================================================================

/// `list_code_tasks`: lists the requests people and OneUptime made of AI in the project's code,
/// as Code lists them.
pub const LIST_CODE_TASKS_TOOL_NAME: &str = "list_code_tasks";

/// The arguments `list_code_tasks` takes (`assertAllowedKeys`).
const LIST_CODE_TASKS_ARGUMENTS: [&str; 6] = [
    "repositoryId",
    "filter",
    "search",
    "includeProductionReviews",
    "limit",
    "skip",
];

/// The longest search the schema allows (Node's `maxLength`; the search read is cut at
/// `MAX_CODE_TASK_SEARCH_LENGTH`, as Code reads one).
const CODE_TASK_SEARCH_SCHEMA_MAX_LENGTH: u64 = 200;

fn list_code_tasks_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "repositoryId": { "type": "string", "description": "CodeRepository UUID." },
            "filter": { "type": "string", "enum": TASK_LIST_FILTERS },
            "search": {
                "type": "string",
                "maxLength": CODE_TASK_SEARCH_SCHEMA_MAX_LENGTH,
                "description": "Title or #number search.",
            },
            "includeProductionReviews": {
                "type": "boolean",
                "description": "List PR production reviews.",
            },
            "limit": {
                "type": "number",
                "minimum": 1,
                "maximum": MAX_LIST_LIMIT,
                "description": "Max results (default 20).",
            },
            "skip": {
                "type": "number",
                "minimum": 0,
                "maximum": MAX_LIST_SKIP,
                "description": "Pagination offset.",
            },
        },
        "additionalProperties": false,
    })
}

/// What a page of code tasks is answered with, Node's keys in Node's order.
struct CodeTaskPage<'a> {
    project_id: &'a str,
    repository_id: Option<Uuid>,
    tasks: Vec<Value>,
    total: i64,
    skip: i64,
    limit: i64,
    redaction_count: usize,
}

impl ClosedLoopTools<'_> {
    /// `list_code_tasks` (`handleListCodeTasks`): the code tasks of the repositories the caller
    /// may read, or of one of them, the latest first - held to the runs the caller may read
    /// (`AIRunOutputReadFilter`), their words redacted.
    async fn list_code_tasks(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            LIST_CODE_TASKS_TOOL_NAME,
            &LIST_CODE_TASKS_ARGUMENTS,
            arguments,
        )?;
        let Some(auth) = self.auth else {
            return Err(McpToolFailure::from(not_run_message(
                LIST_CODE_TASKS_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, READ_FAMILY).await?;

        let repository_id = read_optional_uuid(arguments, "repositoryId")?;
        let filter =
            read_optional_enum(arguments, "filter", &TASK_LIST_FILTERS)?.unwrap_or(ALL_TASKS);
        let search = read_task_search(arguments.get("search"));
        let is_production_reviews =
            arguments.get("includeProductionReviews") == Some(&Value::Bool(true));
        let limit = read_bounded_int(
            arguments.get("limit"),
            DEFAULT_LIST_LIMIT,
            1,
            MAX_LIST_LIMIT,
        )?;
        let skip = read_bounded_int(arguments.get("skip"), 0, 0, MAX_LIST_SKIP)?;

        let project = Uuid::parse_str(&caller.project_id)
            .map_err(|_| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let pool = self
            .service
            .primary_pool()
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let request = TaskListRequest {
            repositories: match repository_id {
                Some(id) => TaskListRepositories::One(id),
                None => TaskListRepositories::Readable,
            },
            filter,
            search,
            is_production_reviews,
            limit,
            skip,
        };
        let list = read_task_list(self.service, pool, &caller.props, project, request)
            .await
            .map_err(|error| redacted_refusal(status_of(&error), &error.to_string()))?;
        let (summaries, total) = match list {
            TaskList::NothingReadable => {
                // Nothing was read: Node answered so before it read a task.
                let mut citation = Map::from_iter([("label".to_owned(), json!("Code Tasks (0)"))]);
                if let Some(url) =
                    dashboard_url(self.dashboard_base_url, &caller.project_id, "code")
                {
                    citation.insert("url".to_owned(), json!(url));
                }
                return Ok(json!({
                    "success": true,
                    "tool": LIST_CODE_TASKS_TOOL_NAME,
                    "returnedCount": 0,
                    "totalCount": 0,
                    "skip": skip,
                    "limit": limit,
                    "hasMore": false,
                    "redactionCount": 0,
                    "tasks": [],
                    "citation": citation,
                }));
            }
            TaskList::Page { tasks, total_count } => (tasks, total_count),
        };

        let mut redaction_count = 0;
        let tasks: Vec<Value> = summaries
            .iter()
            .map(|summary| {
                let (task, count) = self.code_task_item(&caller.project_id, summary);
                redaction_count += count;
                task
            })
            .collect();
        Ok(self.code_task_page(CodeTaskPage {
            project_id: &caller.project_id,
            repository_id,
            tasks,
            total,
            skip,
            limit,
            redaction_count,
        }))
    }

    /// A task as `list_code_tasks` answers it: what Code's list shows of it (`CodeTaskSummaryJSON`),
    /// its words redacted, and a link to it; with how many redactions were made.
    fn code_task_item(&self, project_id: &str, summary: &Map<String, Value>) -> (Value, usize) {
        fn text(value: Option<&Value>) -> Option<&str> {
            value.and_then(Value::as_str)
        }
        let pull_request = summary.get("pullRequest").and_then(Value::as_object);
        let origin = summary.get("origin").and_then(Value::as_object);
        let title = redact_text(text(summary.get("title")), None);
        let reply = redact_text(
            text(summary.get("latestReply")),
            Some(MAX_SUMMARY_SNIPPET_LENGTH),
        );
        let pull_request_title = redact_text(
            text(pull_request.and_then(|pull_request| pull_request.get("title"))),
            None,
        );
        let origin_label = redact_text(text(origin.and_then(|origin| origin.get("label"))), None);
        let error = redact_text(
            text(summary.get("errorMessage")),
            Some(MAX_SUMMARY_SNIPPET_LENGTH),
        );
        let count =
            title.count + reply.count + pull_request_title.count + origin_label.count + error.count;

        let id = text(summary.get("id")).unwrap_or_default().to_owned();
        let field = |key: &str| summary.get(key).cloned().unwrap_or(Value::Null);
        let mut item = Map::new();
        item.insert("id".to_owned(), json!(id));
        if let Some(number) = summary.get("taskNumber") {
            item.insert("taskNumber".to_owned(), number.clone());
        }
        item.insert("title".to_owned(), json!(title.text));
        item.insert("recipe".to_owned(), field("recipe"));
        item.insert("state".to_owned(), field("state"));
        item.insert("isQueued".to_owned(), field("isQueued"));
        item.insert(
            "codeRepositoryId".to_owned(),
            match text(summary.get("codeRepositoryId")) {
                Some(repository) if !repository.is_empty() => json!(repository),
                _ => Value::Null,
            },
        );
        item.insert("turnCount".to_owned(), field("turnCount"));
        item.insert("createdAt".to_owned(), field("createdAt"));
        item.insert("lastActivityAt".to_owned(), field("lastActivityAt"));
        if !reply.text.is_empty() {
            item.insert("latestReply".to_owned(), json!(reply.text));
        }
        if !error.text.is_empty() {
            item.insert("errorMessage".to_owned(), json!(error.text));
        }
        if let Some(pull_request) = pull_request {
            let mut shown = Map::new();
            if let Some(number) = pull_request.get("number") {
                shown.insert("number".to_owned(), number.clone());
            }
            if !pull_request_title.text.is_empty() {
                shown.insert("title".to_owned(), json!(pull_request_title.text));
            }
            for key in ["url", "branch"] {
                if let Some(value) = text(pull_request.get(key)).filter(|value| !value.is_empty()) {
                    shown.insert(key.to_owned(), json!(value));
                }
            }
            shown.insert(
                "state".to_owned(),
                pull_request.get("state").cloned().unwrap_or(Value::Null),
            );
            if let Some(production) = pull_request
                .get("production")
                .filter(|production| !production.is_null())
            {
                shown.insert("production".to_owned(), production.clone());
            }
            item.insert("pullRequest".to_owned(), Value::Object(shown));
        }
        if let Some(changes) = summary.get("changes").filter(|changes| !changes.is_null()) {
            item.insert("changes".to_owned(), changes.clone());
        }
        if let Some(origin) = origin {
            let mut shown = Map::new();
            shown.insert(
                "type".to_owned(),
                origin.get("type").cloned().unwrap_or(Value::Null),
            );
            if let Some(record) = text(origin.get("recordId")).filter(|record| !record.is_empty()) {
                shown.insert("recordId".to_owned(), json!(record));
            }
            if !origin_label.text.is_empty() {
                shown.insert("label".to_owned(), json!(origin_label.text));
            }
            for key in ["url", "insightType"] {
                if let Some(value) = text(origin.get(key)).filter(|value| !value.is_empty()) {
                    shown.insert(key.to_owned(), json!(value));
                }
            }
            item.insert("origin".to_owned(), Value::Object(shown));
        }
        let sub_path = format!("code/task/{}", encode_uri_component(&id));
        if let Some(url) = dashboard_url(self.dashboard_base_url, project_id, &sub_path) {
            item.insert("url".to_owned(), json!(url));
        }
        (Value::Object(item), count)
    }

    /// `list_code_tasks`' answer for a page of tasks, linked to the repository's tasks or Code.
    fn code_task_page(&self, page: CodeTaskPage<'_>) -> Value {
        let returned = page.tasks.len();
        let sub_path = match page.repository_id {
            Some(id) => format!("code/repository/{}", encode_uri_component(&id.to_string())),
            None => "code".to_owned(),
        };
        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(format!("Code Tasks ({returned} of {})", page.total)),
        )]);
        if let Some(url) = dashboard_url(self.dashboard_base_url, page.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        json!({
            "success": true,
            "tool": LIST_CODE_TASKS_TOOL_NAME,
            "returnedCount": returned,
            "totalCount": page.total,
            "skip": page.skip,
            "limit": page.limit,
            "hasMore": page.skip + i64::try_from(returned).unwrap_or(i64::MAX) < page.total,
            "redactionCount": page.redaction_count,
            "tasks": page.tasks,
            "citation": citation,
        })
    }
}

// ============================================================================
// `list_auto_remediation_suggestions` (`handleListAutoRemediationSuggestions`)
// ============================================================================

/// `list_auto_remediation_suggestions`: lists the fixes OneUptime AI proposed, with their plans
/// and how they went.
pub const LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME: &str = "list_auto_remediation_suggestions";

/// The arguments `list_auto_remediation_suggestions` takes: its input schema's properties.
const LIST_SUGGESTIONS_ARGUMENTS: [&str; 6] = [
    "incidentId",
    "alertId",
    "status",
    "verificationStatus",
    "limit",
    "skip",
];

/// `AutoRemediationSuggestionStatus` and `AutoRemediationVerificationStatus`, in Node's order.
const SUGGESTION_STATUSES: [&str; 6] = [
    "Planning",
    "Suggested",
    "Approved",
    "AutoExecuted",
    "Dismissed",
    "NoneApplicable",
];
const VERIFICATION_STATUSES: [&str; 4] = ["Pending", "Verified", "Failed", "Skipped"];

/// What a suggestion is read with (`handleListAutoRemediationSuggestions`' select).
const SUGGESTION_SELECT: [&str; 24] = [
    "_id",
    "status",
    "executionMode",
    "suggestionType",
    "verificationStatus",
    "verificationCompletedAt",
    "verificationNote",
    "incidentId",
    "alertId",
    "runbookId",
    "runbookNameSnapshot",
    "savedAsRunbookId",
    "ruleNameSnapshot",
    "kubernetesClusterId",
    "resourceType",
    "resourceId",
    "aiRunId",
    "runbookExecutionId",
    "rationaleMarkdown",
    "commandPlan",
    "mcpToolCallPlan",
    "approvedAt",
    "dismissedAt",
    "createdAt",
];

fn list_suggestions_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "incidentId": { "type": "string", "description": "Incident UUID." },
            "alertId": { "type": "string", "description": "Alert UUID." },
            "status": { "type": "string", "enum": SUGGESTION_STATUSES },
            "verificationStatus": { "type": "string", "enum": VERIFICATION_STATUSES },
            "limit": {
                "type": "number",
                "minimum": 1,
                "maximum": MAX_LIST_LIMIT,
                "description": "Max results (default 20).",
            },
            "skip": {
                "type": "number",
                "minimum": 0,
                "maximum": MAX_LIST_SKIP,
                "description": "Pagination offset.",
            },
        },
        "additionalProperties": false,
    })
}

/// The answer for a subject the caller does not see: no suggestion, as Node answers it.
fn no_suggestions(skip: i64, limit: i64) -> Value {
    json!({
        "success": true,
        "tool": LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME,
        "returnedCount": 0,
        "totalCount": 0,
        "skip": skip,
        "limit": limit,
        "hasMore": false,
        "isTruncated": false,
        "redactionCount": 0,
        "suggestions": [],
        "citation": { "label": "Auto-Remediation Suggestions (0)" },
    })
}

impl ClosedLoopTools<'_> {
    /// Whether the caller sees the incident or alert `id` of their project: read as they read
    /// it, its privacy included (`IncidentService.findOneBy`/`AlertService.findOneBy` under
    /// their props).
    async fn sees_subject(
        &self,
        caller: &ToolCaller,
        table_name: &str,
        id: Uuid,
    ) -> Result<bool, McpToolFailure> {
        let table = find_table(table_name)
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let query = Map::from_iter([
            ("_id".to_owned(), json!(id.to_string())),
            ("projectId".to_owned(), json!(caller.project_id)),
        ]);
        let select = Map::from_iter([("_id".to_owned(), json!(true))]);
        let found = self
            .service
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
        Ok(!found.rows.is_empty())
    }

    /// `list_auto_remediation_suggestions` (`handleListAutoRemediationSuggestions`): the fixes
    /// OneUptime AI proposed, the latest first - as the caller may read them, the privacy of
    /// their incident or alert included (the service's own filters), and none whose AI run the
    /// caller may not read (`AIRunOutputReadFilter`).
    async fn list_auto_remediation_suggestions(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME,
            &LIST_SUGGESTIONS_ARGUMENTS,
            arguments,
        )?;
        let Some(auth) = self.auth else {
            return Err(McpToolFailure::from(not_run_message(
                LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, READ_FAMILY).await?;

        let incident_id = read_optional_uuid(arguments, "incidentId")?;
        let alert_id = read_optional_uuid(arguments, "alertId")?;
        let status = read_optional_enum(arguments, "status", &SUGGESTION_STATUSES)?;
        let verification =
            read_optional_enum(arguments, "verificationStatus", &VERIFICATION_STATUSES)?;
        let limit = read_bounded_int(
            arguments.get("limit"),
            DEFAULT_LIST_LIMIT,
            1,
            MAX_LIST_LIMIT,
        )?;
        let skip = read_bounded_int(arguments.get("skip"), 0, 0, MAX_LIST_SKIP)?;

        // The subject asked about, as the caller sees it: none for one they do not.
        for (table_name, id) in [("Incident", incident_id), ("Alert", alert_id)] {
            if let Some(id) = id {
                if !self.sees_subject(&caller, table_name, id).await? {
                    return Ok(no_suggestions(skip, limit));
                }
            }
        }

        let mut query = Map::from_iter([("projectId".to_owned(), json!(caller.project_id))]);
        for (column, value) in [
            ("incidentId", incident_id.map(|id| id.to_string())),
            ("alertId", alert_id.map(|id| id.to_string())),
            ("status", status.map(ToOwned::to_owned)),
            ("verificationStatus", verification.map(ToOwned::to_owned)),
        ] {
            if let Some(value) = value {
                query.insert(column.to_owned(), json!(value));
            }
        }
        // The service holds the read to the incidents and alerts the caller sees; the AI run
        // behind a suggestion is read only by whoever may read it
        // (`AIRunOutputReadFilter.applyToRunKey`).
        let reader = AiRunReader::of(&caller.props);
        let narrowing: Vec<ScopePredicate> = match reader.reads_every_run {
            true => Vec::new(),
            false => vec![ScopePredicate::AiRun(AiRunCondition::NamesReadableRun {
                column: "aiRunId".to_owned(),
                reader: reader.clone(),
            })],
        };
        let table = find_table("AutoRemediationSuggestion")
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let mut find = FindBy::new(query.clone(), caller.props.clone());
        find.select = Some(
            SUGGESTION_SELECT
                .iter()
                .map(|column| ((*column).to_owned(), json!(true)))
                .collect(),
        );
        find.sort = Some(Map::from_iter([("createdAt".to_owned(), json!("DESC"))]));
        find.skip = u64::try_from(skip).unwrap_or(0);
        find.limit = u32::try_from(limit).unwrap_or(1);
        find.narrowed_by = narrowing.clone();
        let mut count = CountBy::new(query, caller.props.clone());
        count.narrowed_by = narrowing;
        let (found, counted) = futures::join!(
            self.service.find_with(table, find),
            self.service.count_with(table, count, None, false),
        );
        let failed = |error: DbError| redacted_refusal(status_of(&error), &error.to_string());
        let rows = found.map_err(failed)?.rows;
        let total = counted.map_err(failed)?.count;

        let mut redaction_count = 0;
        let mut is_truncated = false;
        let suggestions: Vec<Value> = rows
            .iter()
            .map(|row| {
                let text = |column: &str| row.get(column).and_then(Value::as_str);
                let id_of = |column: &str| {
                    row.get(column)
                        .and_then(ou_db_pg::relation_id::read)
                        .map_or(Value::Null, Value::String)
                };
                let or_null = |text: String| match text.is_empty() {
                    true => Value::Null,
                    false => json!(text),
                };
                let rationale =
                    redact_text(text("rationaleMarkdown"), Some(MAX_MARKDOWN_FIELD_LENGTH));
                let note = redact_text(text("verificationNote"), Some(MAX_SUMMARY_SNIPPET_LENGTH));
                let rule = redact_text(text("ruleNameSnapshot"), None);
                let runbook = redact_text(text("runbookNameSnapshot"), None);
                let (command_plan, command_count, command_cut) =
                    redact_optional_json(row.get("commandPlan"), MAX_PLAN_JSON_LENGTH);
                let (mcp_plan, mcp_count, mcp_cut) =
                    redact_optional_json(row.get("mcpToolCallPlan"), MAX_PLAN_JSON_LENGTH);
                redaction_count += rationale.count
                    + note.count
                    + rule.count
                    + runbook.count
                    + command_count
                    + mcp_count;
                is_truncated |= rationale.is_cut || note.is_cut || command_cut || mcp_cut;

                let id = ou_db_pg::relation_id::read(row.get("_id").unwrap_or(&Value::Null))
                    .unwrap_or_default();
                let incident = id_of("incidentId");
                let alert = id_of("alertId");
                let subject_path = match (incident.as_str(), alert.as_str()) {
                    (Some(incident), _) => {
                        Some(format!("incidents/{}", encode_uri_component(incident)))
                    }
                    (None, Some(alert)) => Some(format!("alerts/{}", encode_uri_component(alert))),
                    (None, None) => None,
                };
                let mut item = Map::from_iter([
                    ("id".to_owned(), json!(id)),
                    ("status".to_owned(), text_or_null(row, "status")),
                    (
                        "executionMode".to_owned(),
                        text_or_null(row, "executionMode"),
                    ),
                    (
                        "suggestionType".to_owned(),
                        text_or_null(row, "suggestionType"),
                    ),
                    (
                        "verificationStatus".to_owned(),
                        text_or_null(row, "verificationStatus"),
                    ),
                    (
                        "verificationCompletedAt".to_owned(),
                        iso_of(row, "verificationCompletedAt"),
                    ),
                ]);
                if !note.text.is_empty() {
                    item.insert("verificationNote".to_owned(), json!(note.text));
                }
                item.extend([
                    ("incidentId".to_owned(), incident),
                    ("alertId".to_owned(), alert),
                    ("runbookId".to_owned(), id_of("runbookId")),
                    ("runbookName".to_owned(), or_null(runbook.text)),
                    ("savedAsRunbookId".to_owned(), id_of("savedAsRunbookId")),
                    ("ruleName".to_owned(), or_null(rule.text)),
                    (
                        "kubernetesClusterId".to_owned(),
                        id_of("kubernetesClusterId"),
                    ),
                    ("resourceType".to_owned(), text_or_null(row, "resourceType")),
                    ("resourceId".to_owned(), id_of("resourceId")),
                    ("aiRunId".to_owned(), id_of("aiRunId")),
                    ("runbookExecutionId".to_owned(), id_of("runbookExecutionId")),
                ]);
                if !rationale.text.is_empty() {
                    item.insert("rationaleMarkdown".to_owned(), json!(rationale.text));
                }
                if let Some(plan) = command_plan {
                    item.insert("commandPlan".to_owned(), plan);
                }
                if let Some(plan) = mcp_plan {
                    item.insert("mcpToolCallPlan".to_owned(), plan);
                }
                item.extend([
                    ("approvedAt".to_owned(), iso_of(row, "approvedAt")),
                    ("dismissedAt".to_owned(), iso_of(row, "dismissedAt")),
                    ("createdAt".to_owned(), iso_of(row, "createdAt")),
                ]);
                if let Some(url) = subject_path.and_then(|path| {
                    dashboard_url(self.dashboard_base_url, &caller.project_id, &path)
                }) {
                    item.insert("url".to_owned(), json!(url));
                }
                Value::Object(item)
            })
            .collect();

        let returned = suggestions.len();
        let sub_path = match (incident_id, alert_id) {
            (Some(id), _) => format!("incidents/{}", encode_uri_component(&id.to_string())),
            (None, Some(id)) => format!("alerts/{}", encode_uri_component(&id.to_string())),
            (None, None) => "ai".to_owned(),
        };
        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(format!(
                "Auto-Remediation Suggestions ({returned} of {total})"
            )),
        )]);
        if let Some(url) = dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        Ok(json!({
            "success": true,
            "tool": LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME,
            "returnedCount": returned,
            "totalCount": total,
            "skip": skip,
            "limit": limit,
            "hasMore": (skip as u64) + (returned as u64) < total,
            "isTruncated": is_truncated,
            "redactionCount": redaction_count,
            "suggestions": suggestions,
            "citation": citation,
        }))
    }
}

// ============================================================================
// `confirm_or_dismiss_insight` (`handleConfirmOrDismissInsight`)
// ============================================================================

/// `confirm_or_dismiss_insight`: records whether an insight was real.
pub const CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME: &str = "confirm_or_dismiss_insight";

/// The arguments `confirm_or_dismiss_insight` takes: its input schema's properties.
const CONFIRM_OR_DISMISS_INSIGHT_ARGUMENTS: [&str; 2] = ["insightId", "verdict"];

/// What an insight read for a verdict says when the caller does not see it (`NotFoundException`).
const INSIGHT_NOT_FOUND: &str = "AI Insight not found (or you do not have access to it).";

fn confirm_or_dismiss_insight_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "insightId": { "type": "string", "description": "AIInsight UUID." },
            "verdict": { "type": "string", "enum": INSIGHT_VERDICTS },
        },
        "required": ["insightId", "verdict"],
        "additionalProperties": false,
    })
}

/// `readRequiredUuid`: a UUID the tool cannot run without.
fn read_required_uuid(arguments: &Map<String, Value>, key: &str) -> Result<Uuid, McpToolFailure> {
    read_optional_uuid(arguments, key)?.ok_or_else(|| refusal(400, format!("'{key}' is required.")))
}

impl ClosedLoopTools<'_> {
    /// `confirm_or_dismiss_insight` (`handleConfirmOrDismissInsight`): the caller's verdict on
    /// an insight they may read - its AI runs included (`AIRunOutputReadFilter`) - recorded as
    /// `AIInsightService.applyHumanVerdict` records it: Dismissed closes the insight, Confirmed
    /// reopens one that was dismissed.
    async fn confirm_or_dismiss_insight(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME,
            &CONFIRM_OR_DISMISS_INSIGHT_ARGUMENTS,
            arguments,
        )?;
        let Some(auth) = self.auth else {
            return Err(McpToolFailure::from(not_run_message(
                CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, FAMILY).await?;
        // `ServerProducts.assertProductIsOn(ProductKey.AIInsights)`.
        if let Some(products) = self.products {
            if let Some(off) = products.first_off(&[ProductKey::AIInsights]).await {
                return Err(refusal(403, product_off_message(off)));
            }
        }
        let insight_id = read_required_uuid(arguments, "insightId")?;
        let verdict =
            read_optional_enum(arguments, "verdict", &INSIGHT_VERDICTS)?.ok_or_else(|| {
                refusal(
                    400,
                    "verdict is required and must be \"Confirmed\" or \"Dismissed\".",
                )
            })?;

        // The insight as the caller reads it, in their project, and only if they may read the
        // AI runs that triaged and fixed it.
        if !self.sees_insight(&caller, insight_id).await? {
            return Err(refusal(404, INSIGHT_NOT_FOUND));
        }

        // `AIInsightService.applyHumanVerdict`, as the insights' own store applies it.
        let pool = self
            .service
            .primary_pool()
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let store = PgAiPipelinesStore::new(pool.clone());
        let updated = store
            .apply_insight_action(
                &insight_id.to_string(),
                AiInsightAction::Verdict {
                    verdict: verdict.to_owned(),
                    user_id: caller.props.user_id.clone(),
                },
            )
            .await
            .map_err(|error| redacted_refusal(status_of(&error), &error.to_string()))?
            .ok_or_else(|| refusal(404, INSIGHT_NOT_FOUND))?;

        let id = insight_id.to_string();
        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(format!("AI Insight {verdict}: {id}")),
        )]);
        let sub_path = format!("ai/insights/{}", encode_uri_component(&id));
        if let Some(url) = dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        Ok(json!({
            "success": true,
            "tool": CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME,
            "insightId": id,
            "verdict": verdict,
            "status": updated.status,
            "citation": citation,
        }))
    }
}

// ============================================================================
// `start_code_task` (`handleStartCodeTask`)
// ============================================================================

/// `start_code_task`: asks AI to investigate or fix code in a repository, as Code's own request
/// box asks.
pub const START_CODE_TASK_TOOL_NAME: &str = "start_code_task";

/// The arguments `start_code_task` takes (`assertAllowedKeys`).
const START_CODE_TASK_ARGUMENTS: [&str; 6] = [
    "repositoryId",
    "message",
    "baseBranch",
    "incidentId",
    "alertId",
    "aiInsightId",
];

fn start_code_task_input_schema() -> Value {
    let id = |description: &str| json!({ "type": "string", "description": description });
    json!({
        "type": "object",
        "properties": {
            "repositoryId": id("CodeRepository UUID."),
            "message": {
                "type": "string",
                "minLength": 1,
                "description": "Instructions for the AI agent.",
            },
            "baseBranch": id("Optional base branch name."),
            "incidentId": id("Incident UUID context."),
            "alertId": id("Alert UUID context."),
            "aiInsightId": id("AIInsight UUID context."),
        },
        "required": ["repositoryId", "message"],
        "additionalProperties": false,
    })
}

impl ClosedLoopTools<'_> {
    /// Whether the caller may read the insight `insight_id` of their project: as they read it,
    /// and only if they may read the AI runs that triaged and fixed it
    /// (`AIRunOutputReadFilter.applyToRunKey` on `triageAiRunId` and `fixAiRunId`).
    async fn sees_insight(
        &self,
        caller: &ToolCaller,
        insight_id: Uuid,
    ) -> Result<bool, McpToolFailure> {
        let reader = AiRunReader::of(&caller.props);
        let narrowing: Vec<ScopePredicate> = match reader.reads_every_run {
            true => Vec::new(),
            false => INSIGHT_RUN_KEYS
                .iter()
                .map(|column| {
                    ScopePredicate::AiRun(AiRunCondition::NamesReadableRun {
                        column: (*column).to_owned(),
                        reader: reader.clone(),
                    })
                })
                .collect(),
        };
        let table = find_table("AIInsight")
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let query = Map::from_iter([
            ("_id".to_owned(), json!(insight_id.to_string())),
            ("projectId".to_owned(), json!(caller.project_id)),
        ]);
        let mut find = FindBy::new(query, caller.props.clone());
        find.select = Some(
            ["_id", "projectId", "title", "status"]
                .into_iter()
                .map(|column| (column.to_owned(), json!(true)))
                .collect(),
        );
        find.limit = 1;
        find.narrowed_by = narrowing;
        let found = self
            .service
            .find_with(table, find)
            .await
            .map_err(|error| redacted_refusal(status_of(&error), &error.to_string()))?;
        Ok(found.rows.first().is_some_and(|row| {
            row.get("projectId")
                .and_then(ou_db_pg::relation_id::read)
                .is_none_or(|project| project.eq_ignore_ascii_case(&caller.project_id))
        }))
    }

    /// `start_code_task` (`handleStartCodeTask`): a task in a repository the caller may read and
    /// ask AI to work in, while AI can work there - with the incident and alert it names as its
    /// context, read as the caller reads them, on behalf of an insight they may read.
    async fn start_code_task(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            START_CODE_TASK_TOOL_NAME,
            &START_CODE_TASK_ARGUMENTS,
            arguments,
        )?;
        let (Some(auth), Some(code)) = (self.auth, self.code_tasks) else {
            return Err(McpToolFailure::from(not_run_message(
                START_CODE_TASK_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, FAMILY).await?;
        // `ServerProducts.assertProductIsOn(ProductKey.Code)`.
        if let Some(products) = self.products {
            if let Some(off) = products.first_off(&[ProductKey::Code]).await {
                return Err(refusal(403, product_off_message(off)));
            }
        }
        let read_failed = |error: DbError| redacted_refusal(status_of(&error), &error.to_string());
        let repository_id = read_required_uuid(arguments, "repositoryId")?;
        let message = read_task_message(arguments.get("message")).map_err(read_failed)?;
        let picked_branch = read_task_branch(arguments.get("baseBranch")).map_err(read_failed)?;
        let incident_id = read_optional_uuid(arguments, "incidentId")?;
        let alert_id = read_optional_uuid(arguments, "alertId")?;
        let insight_id = read_optional_uuid(arguments, "aiInsightId")?;
        let project = Uuid::parse_str(&caller.project_id)
            .map_err(|_| redacted_refusal(500, "Closed-loop tool execution failed."))?;

        // The repository as the caller reads it, held to what asking in Code is held to, and
        // the incident and alert read into the task's context as the caller reads them.
        let records: Vec<(&'static str, Uuid)> = incident_id
            .map(|id| ("Incident", id))
            .into_iter()
            .chain(alert_id.map(|id| ("Alert", id)))
            .collect();
        let prepared = code
            .prepare_agent_task(&caller.props, project, repository_id, &records)
            .await
            .map_err(read_failed)?;
        // The insight, only when the caller may read it and the runs behind it.
        if let Some(id) = insight_id {
            if !self.sees_insight(&caller, id).await? {
                return Err(refusal(404, INSIGHT_NOT_FOUND));
            }
        }
        let repository = prepared.repository_id().to_string();
        let repository_name = prepared.repository_name().map(str::to_owned);
        let started = code
            .start_prepared_task(
                &caller.props,
                project,
                prepared,
                &message,
                picked_branch,
                insight_id,
            )
            .await
            .map_err(read_failed)?;

        let task_id = started.task_id.to_string();
        let title = redact_text(Some(&started.title), None);
        let mut answer = Map::new();
        answer.insert("success".to_owned(), json!(true));
        answer.insert("tool".to_owned(), json!(START_CODE_TASK_TOOL_NAME));
        answer.insert("taskId".to_owned(), json!(task_id));
        answer.insert("repositoryId".to_owned(), json!(repository));
        answer.insert(
            "repositoryName".to_owned(),
            repository_name
                .filter(|name| !name.is_empty())
                .map_or(Value::Null, |name| json!(name)),
        );
        answer.insert("status".to_owned(), json!(started.status));
        answer.insert(
            "title".to_owned(),
            match title.text.is_empty() {
                true => Value::Null,
                false => json!(title.text),
            },
        );
        if let Some(branch) = &started.base_branch {
            answer.insert("baseBranch".to_owned(), json!(branch));
        }
        if let Some(id) = insight_id {
            answer.insert("aiInsightId".to_owned(), json!(id.to_string()));
        }
        answer.insert("redactionCount".to_owned(), json!(title.count));
        let label = match title.text.is_empty() {
            true => task_id.clone(),
            false => title.text.clone(),
        };
        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(format!("Code Task started: {label}")),
        )]);
        let sub_path = format!("code/task/{}", encode_uri_component(&task_id));
        if let Some(url) = dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        answer.insert("citation".to_owned(), Value::Object(citation));
        Ok(Value::Object(answer))
    }
}

// ============================================================================
// get_ai_outcomes (`handleGetAiOutcomes`)
// ============================================================================

/// `get_ai_outcomes`.
pub const GET_AI_OUTCOMES_TOOL_NAME: &str = "get_ai_outcomes";

/// The arguments `get_ai_outcomes` takes (`additionalProperties: false`).
const GET_AI_OUTCOMES_ARGUMENTS: [&str; 4] = ["part", "outcome", "limit", "skip"];

/// `AI_OUTCOMES_PARTS`.
const AI_OUTCOMES_PARTS: [&str; 9] = [
    "pages",
    "remediationFixes",
    "pullRequestFixes",
    "rootCauses",
    "dataSecurityAnalyses",
    "dataSecurityChanges",
    "dataSecurityProposals",
    "issueVerdicts",
    "leaks",
];

/// The outcomes of each part, by the key its count has in the part's counts
/// (`AI_OUTCOMES_PART_OUTCOMES`).
const AI_OUTCOMES_PART_OUTCOMES: [(&str, &[&str]); 9] = [
    (
        "pages",
        &[
            "resolvedByAi",
            "recoveredOnItsOwn",
            "handledByPerson",
            "handedOff",
            "holdTimeRanOut",
            "pageNowPressed",
            "holding",
        ],
    ),
    (
        "remediationFixes",
        &["verified", "failed", "pending", "skipped"],
    ),
    (
        "pullRequestFixes",
        &[
            "verified",
            "regressed",
            "watching",
            "awaitingDeploy",
            "unverifiable",
        ],
    ),
    ("rootCauses", &["confirmed", "partial", "wrong"]),
    ("dataSecurityAnalyses", &["analyzed"]),
    (
        "dataSecurityChanges",
        &["proven", "waiting", "undone", "failed"],
    ),
    ("dataSecurityProposals", &["approved", "dismissed"]),
    (
        "issueVerdicts",
        &["agreed", "disagreed", "waiting", "cannotTell"],
    ),
    ("leaks", &["fixed", "open", "foundAfter"]),
];

/// `isAiOutcomesPartOutcome`.
fn is_part_outcome(part: &str, outcome: &str) -> bool {
    AI_OUTCOMES_PART_OUTCOMES
        .iter()
        .any(|(name, outcomes)| *name == part && outcomes.contains(&outcome))
}

fn get_ai_outcomes_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "part": {
                "type": "string",
                "enum": AI_OUTCOMES_PARTS,
                "description": "Drill-down category.",
            },
            "outcome": { "type": "string", "description": "Outcome key within part." },
            "limit": {
                "type": "number",
                "minimum": 1,
                "maximum": MAX_LIST_LIMIT,
                "description": "Max drill-down records.",
            },
            "skip": {
                "type": "number",
                "minimum": 0,
                "maximum": MAX_LIST_SKIP,
                "description": "Pagination offset.",
            },
        },
        "additionalProperties": false,
    })
}

/// A record of AI Results with its text redacted, as Node's tool redacted it: the finding, the
/// incident's or alert's title, the pull request's title, the runbook, the proposal and the
/// Data Security issue's title. Adds what it redacted to `redaction_count`.
fn redacted_record(record: &Value, redaction_count: &mut usize) -> Value {
    let Some(fields) = record.as_object() else {
        return record.clone();
    };
    let mut fields = fields.clone();
    let mut redact = |text: Option<&Value>| -> Option<Value> {
        let text = text
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())?;
        let pass = redact_text(Some(text), None);
        *redaction_count += pass.count;
        Some(json!(pass.text))
    };
    for key in [
        "summary",
        "pullRequestTitle",
        "runbookName",
        "proposalTitle",
    ] {
        if let Some(text) = redact(fields.get(key)) {
            fields.insert(key.to_owned(), text);
        }
    }
    for key in ["subject", "dataSecurityIssue"] {
        let Some(Value::Object(nested)) = fields.get(key) else {
            continue;
        };
        let mut nested = nested.clone();
        if let Some(title) = redact(nested.get("title")) {
            nested.insert("title".to_owned(), title);
        }
        fields.insert(key.to_owned(), Value::Object(nested));
    }
    Value::Object(fields)
}

impl ClosedLoopTools<'_> {
    /// `get_ai_outcomes` (`handleGetAiOutcomes`): AI Results' twelve weeks of numbers, or the
    /// records one of them counts - read as the caller in their project
    /// (`resolveClosedLoopContext` in read mode), each part as they may read it, through the
    /// readers the AI Results page's routes call.
    async fn get_ai_outcomes(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            GET_AI_OUTCOMES_TOOL_NAME,
            &GET_AI_OUTCOMES_ARGUMENTS,
            arguments,
        )?;
        let (Some(auth), Some(readers)) = (self.auth, self.ai_outcomes) else {
            return Err(McpToolFailure::from(not_run_message(
                GET_AI_OUTCOMES_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, READ_FAMILY).await?;
        let part = read_optional_enum(arguments, "part", &AI_OUTCOMES_PARTS)?;
        let outcome = read_optional_string(arguments, "outcome")?;
        let citation_url = dashboard_url(self.dashboard_base_url, &caller.project_id, "ai/results");
        let failed = |error: AiOutcomesReadError| redacted_refusal(error.status, &error.message);

        if part.is_some() || outcome.is_some() {
            let (Some(part), Some(outcome)) = (part, outcome) else {
                return Err(refusal(
                    400,
                    "Pass both 'part' and 'outcome' to drill into AI outcome records, or omit both for the 12-week summary.",
                ));
            };
            if !is_part_outcome(part, &outcome) {
                return Err(refusal(
                    400,
                    format!("Invalid outcome '{outcome}' for part '{part}'."),
                ));
            }
            let limit = read_bounded_int(
                arguments.get("limit"),
                DEFAULT_LIST_LIMIT,
                1,
                MAX_LIST_LIMIT,
            )?;
            let skip = read_bounded_int(arguments.get("skip"), 0, 0, MAX_LIST_SKIP)?;
            let ask = AiOutcomeRecordsAsk {
                part: part.to_owned(),
                outcome,
                skip: usize::try_from(skip).unwrap_or(0),
                page_size: usize::try_from(limit).unwrap_or(1),
            };
            let read = readers
                .records(&caller.props, &caller.project_id, &ask)
                .await
                .map_err(failed)?;
            let mut redaction_count = 0;
            let records: Vec<Value> = read["records"]
                .as_array()
                .map(|records| {
                    records
                        .iter()
                        .map(|record| redacted_record(record, &mut redaction_count))
                        .collect()
                })
                .unwrap_or_default();
            let total = read["total"].as_u64().unwrap_or(0);
            let mut citation = Map::from_iter([(
                "label".to_owned(),
                json!(format!("AI Outcomes: {part}/{} ({total})", ask.outcome)),
            )]);
            if let Some(url) = citation_url {
                citation.insert("url".to_owned(), json!(url));
            }
            return Ok(json!({
                "success": true,
                "tool": GET_AI_OUTCOMES_TOOL_NAME,
                "part": read["part"],
                "outcome": read["outcome"],
                "returnedCount": records.len(),
                "totalCount": total,
                "nextSkip": read["nextSkip"],
                "redactionCount": redaction_count,
                "records": records,
                "citation": citation,
            }));
        }

        let outcomes = readers
            .outcomes(&caller.props, &caller.project_id)
            .await
            .map_err(failed)?;
        let mut citation =
            Map::from_iter([("label".to_owned(), json!("AI Outcomes (12-week summary)"))]);
        if let Some(url) = citation_url {
            citation.insert("url".to_owned(), json!(url));
        }
        Ok(json!({
            "success": true,
            "tool": GET_AI_OUTCOMES_TOOL_NAME,
            "redactionCount": 0,
            "outcomes": outcomes,
            "citation": citation,
        }))
    }
}

// ============================================================================
// trigger_runbook (`handleTriggerRunbook`)
// ============================================================================

/// `trigger_runbook`.
pub const TRIGGER_RUNBOOK_TOOL_NAME: &str = "trigger_runbook";

/// The arguments `trigger_runbook` takes (`additionalProperties: false`).
const TRIGGER_RUNBOOK_ARGUMENTS: [&str; 5] = [
    "runbookId",
    "incidentId",
    "alertId",
    "scheduledMaintenanceId",
    "inputs",
];

/// Who may start a run (`RUNBOOK_EXECUTE_PERMISSIONS`, RunbookExecution's create list).
const RUNBOOK_EXECUTE_PERMISSIONS: [&str; 6] = [
    "ProjectOwner",
    "ProjectAdmin",
    "CreateRunbookExecution",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
];

/// A refused start (`RUNBOOK_RUN_REFUSED_MESSAGE`).
const RUNBOOK_RUN_REFUSED_MESSAGE: &str =
    "You do not have permission to start runbook executions in this project.";

fn trigger_runbook_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "runbookId": { "type": "string", "description": "Runbook UUID." },
            "incidentId": { "type": "string", "description": "Incident UUID." },
            "alertId": { "type": "string", "description": "Alert UUID." },
            "scheduledMaintenanceId": { "type": "string", "description": "Maintenance UUID." },
            "inputs": {
                "type": "object",
                "description": "JSON inputs for runbook steps.",
                "additionalProperties": true,
            },
        },
        "required": ["runbookId"],
        "additionalProperties": false,
    })
}

impl ClosedLoopTools<'_> {
    /// Whether the record `id` of `table` is one of the caller's project they may read, by
    /// their own permissions (`findOneBy` with the caller's props).
    async fn reads_record(
        &self,
        caller: &ToolCaller,
        table_name: &str,
        id: Uuid,
    ) -> Result<bool, McpToolFailure> {
        let table = find_table(table_name)
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let query = Map::from_iter([
            ("_id".to_owned(), json!(id.to_string())),
            ("projectId".to_owned(), json!(caller.project_id)),
        ]);
        let select = Map::from_iter([("_id".to_owned(), json!(true))]);
        match self
            .service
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
        {
            Ok(found) => Ok(!found.rows.is_empty()),
            Err(DbError::NotAuthorized(_)) => Ok(false),
            Err(error) => Err(redacted_refusal(status_of(&error), &error.to_string())),
        }
    }

    /// `trigger_runbook` (`handleTriggerRunbook`): starts a run of one of the caller's project's
    /// runbooks, as **Run** on its page does, through the run route as the caller - which holds
    /// the run to what Node held it to: the permission to run runbooks, the runbook's labels
    /// and owned scope (`RunbookRunAccess`), the linked records the caller may read and the
    /// owners of a private one (`RunbookPrivateRecordAccess`), and the runbook's inputs.
    async fn trigger_runbook(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            TRIGGER_RUNBOOK_TOOL_NAME,
            &TRIGGER_RUNBOOK_ARGUMENTS,
            arguments,
        )?;
        let (Some(auth), Some(api)) = (self.auth, self.api) else {
            return Err(McpToolFailure::from(not_run_message(
                TRIGGER_RUNBOOK_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, FAMILY).await?;
        if let Some(products) = self.products {
            if let Some(off) = products.first_off(&[ProductKey::Runbooks]).await {
                return Err(refusal(403, product_off_message(off)));
            }
        }
        let runbook_id = read_required_uuid(arguments, "runbookId")?;
        let incident_id = read_optional_uuid(arguments, "incidentId")?;
        let alert_id = read_optional_uuid(arguments, "alertId")?;
        let maintenance_id = read_optional_uuid(arguments, "scheduledMaintenanceId")?;

        // The permission to run runbooks before any record of the project is read.
        if !caller.props.is_master_admin
            && !holds_any_of(
                &caller.props,
                &caller.project_id,
                &RUNBOOK_EXECUTE_PERMISSIONS,
            )
        {
            return Err(refusal(422, RUNBOOK_RUN_REFUSED_MESSAGE));
        }

        // The runbook, read as OneUptime: one of another project is not found.
        let table = find_table("Runbook")
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let select: Map<String, Value> = ["_id", "projectId", "name"]
            .iter()
            .map(|column| ((*column).to_owned(), json!(true)))
            .collect();
        let runbook = self
            .service
            .find_one_by_id(table, runbook_id, Some(&select), &InteractionProps::root())
            .await
            .map_err(|error| redacted_refusal(status_of(&error), &error.to_string()))?
            .filter(|row| {
                row.get("projectId")
                    .and_then(ou_db_pg::relation_id::read)
                    .is_some_and(|project| project.eq_ignore_ascii_case(&caller.project_id))
            })
            .ok_or_else(|| refusal(404, "Runbook not found."))?;
        let named = runbook
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(ToOwned::to_owned);
        let runbook_name = named.clone().unwrap_or_else(|| "Runbook".to_owned());

        // The records it is linked to, read as the caller: one they do not see is not found.
        for (table_name, id, noun) in [
            ("Incident", incident_id, "Incident"),
            ("Alert", alert_id, "Alert"),
            (
                "ScheduledMaintenance",
                maintenance_id,
                "Scheduled Maintenance",
            ),
        ] {
            if let Some(id) = id {
                if !self.reads_record(&caller, table_name, id).await? {
                    return Err(refusal(
                        404,
                        format!("{noun} not found (or you do not have access to it)."),
                    ));
                }
            }
        }

        let mut body = Map::new();
        for (key, id) in [
            ("incidentId", incident_id),
            ("alertId", alert_id),
            ("scheduledMaintenanceId", maintenance_id),
        ] {
            if let Some(id) = id {
                body.insert(key.to_owned(), json!(id.to_string()));
            }
        }
        if let Some(inputs) = arguments.get("inputs").filter(|inputs| !inputs.is_null()) {
            body.insert("inputs".to_owned(), inputs.clone());
        }
        let headers = credential_headers(ctx).map_err(|_| {
            refusal(
                401,
                "API key or OAuth sign-in is required to run closed-loop MCP tools.",
            )
        })?;
        let answer = api
            .post_json(
                &format!("/runbook/run/{runbook_id}"),
                Value::Object(body),
                &headers,
            )
            .await
            .map_err(|error| redacted_refusal(500, &error))?;
        if !answer.is_success() {
            return Err(redacted_refusal(answer.status, &answer.error_message()));
        }
        let execution_id = answer.body["runbookExecutionId"].clone();
        let status = answer.body["status"]
            .as_str()
            .filter(|status| !status.is_empty())
            .unwrap_or("Scheduled")
            .to_owned();

        let mut out = Map::from_iter([
            ("success".to_owned(), json!(true)),
            ("tool".to_owned(), json!(TRIGGER_RUNBOOK_TOOL_NAME)),
            ("runbookId".to_owned(), json!(runbook_id.to_string())),
            ("runbookName".to_owned(), json!(runbook_name)),
            ("runbookExecutionId".to_owned(), execution_id),
            ("status".to_owned(), json!(status)),
        ]);
        for (key, id) in [
            ("incidentId", incident_id),
            ("alertId", alert_id),
            ("scheduledMaintenanceId", maintenance_id),
        ] {
            if let Some(id) = id {
                out.insert(key.to_owned(), json!(id.to_string()));
            }
        }
        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(format!(
                "Runbook started: {}",
                named.unwrap_or_else(|| runbook_id.to_string())
            )),
        )]);
        if let Some(url) = dashboard_url(
            self.dashboard_base_url,
            &caller.project_id,
            &format!("runbooks/{}", encode_uri_component(&runbook_id.to_string())),
        ) {
            citation.insert("url".to_owned(), json!(url));
        }
        out.insert("citation".to_owned(), Value::Object(citation));
        Ok(Value::Object(out))
    }
}

// ============================================================================
// trigger_workflow (`handleTriggerWorkflow`)
// ============================================================================

/// `trigger_workflow`.
pub const TRIGGER_WORKFLOW_TOOL_NAME: &str = "trigger_workflow";

/// The arguments `trigger_workflow` takes (`additionalProperties: false`).
const TRIGGER_WORKFLOW_ARGUMENTS: [&str; 4] = [
    "workflowId",
    "data",
    "isDryRun",
    "failOnUnresolvedReferences",
];

fn trigger_workflow_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "workflowId": { "type": "string", "description": "Workflow UUID." },
            "data": {
                "type": "object",
                "description": "Trigger payload values.",
                "additionalProperties": true,
            },
            "isDryRun": { "type": "boolean", "description": "Dry run without writes." },
            "failOnUnresolvedReferences": {
                "type": "boolean",
                "description": "Fail on unresolved refs.",
            },
        },
        "required": ["workflowId"],
        "additionalProperties": false,
    })
}

impl ClosedLoopTools<'_> {
    /// `trigger_workflow` (`handleTriggerWorkflow`): queues a run of one of the caller's
    /// project's workflows, as **Run Workflow** does, through the workflow service as the
    /// caller - which holds it to what Node held it to: the permission to run workflows, the
    /// workflow's project, what it runs as, its labels and owned scope
    /// (`WorkflowRunAccess.assertMayRunWorkflow`), and the record a record trigger is named by,
    /// looked up as the caller (`resolveRunRecordValues`).
    async fn trigger_workflow(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            TRIGGER_WORKFLOW_TOOL_NAME,
            &TRIGGER_WORKFLOW_ARGUMENTS,
            arguments,
        )?;
        let (Some(auth), Some(workflow_runs)) = (self.auth, self.workflow_runs) else {
            return Err(McpToolFailure::from(not_run_message(
                TRIGGER_WORKFLOW_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, FAMILY).await?;
        if let Some(products) = self.products {
            if let Some(off) = products.first_off(&[ProductKey::Workflows]).await {
                return Err(refusal(403, product_off_message(off)));
            }
        }
        let workflow_id = read_required_uuid(arguments, "workflowId")?;
        // `data`, when given, is a JSON object: null, a list and anything else are refused.
        let data = match arguments.get("data") {
            None => json!({}),
            Some(Value::Object(data)) => Value::Object(data.clone()),
            Some(_) => return Err(refusal(400, "'data' must be a JSON object.")),
        };
        let is_dry_run = arguments.get("isDryRun") == Some(&Value::Bool(true));
        let fail_on_unresolved_references =
            arguments.get("failOnUnresolvedReferences") == Some(&Value::Bool(true));

        workflow_runs
            .start_run(
                &caller.props,
                WorkflowRunAsk {
                    workflow_id,
                    data,
                    is_dry_run,
                    fail_on_unresolved_references,
                },
            )
            .await
            .map_err(|refused| redacted_refusal(refused.status, &refused.message))?;

        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(format!("Workflow scheduled: {workflow_id}")),
        )]);
        if let Some(url) = dashboard_url(
            self.dashboard_base_url,
            &caller.project_id,
            &format!(
                "workflows/{}",
                encode_uri_component(&workflow_id.to_string())
            ),
        ) {
            citation.insert("url".to_owned(), json!(url));
        }
        Ok(json!({
            "success": true,
            "tool": TRIGGER_WORKFLOW_TOOL_NAME,
            "workflowId": workflow_id.to_string(),
            "status": "Scheduled",
            "isDryRun": is_dry_run,
            "citation": Value::Object(citation),
        }))
    }
}

// ============================================================================
// get_pull_request_production_verdict and watch_pull_request_in_production
// (`ExternalPullRequestWatch`, through its routes)
// ============================================================================

/// The tool that reads a followed pull request's production verdict.
pub const GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME: &str =
    "get_pull_request_production_verdict";

/// The tool that registers a pull request to be followed through its deploy to a verdict.
pub const WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME: &str = "watch_pull_request_in_production";

/// The route `get_pull_request_production_verdict` reads through
/// (`ExternalPullRequestWatch.getPullRequestVerdict`).
pub const PRODUCTION_VERDICT_ROUTE: &str = "/api/ai-agent-task-pull-request/get-production-verdict";

/// The route `watch_pull_request_in_production` registers through
/// (`ExternalPullRequestWatch.watchPullRequest`).
pub const WATCH_PULL_REQUEST_ROUTE: &str = "/api/ai-agent-task-pull-request/watch-pull-request";

/// The arguments `get_pull_request_production_verdict` takes (`assertAllowedKeys`).
const PRODUCTION_VERDICT_ARGUMENTS: [&str; 4] = [
    "pullRequestId",
    "pullRequestUrl",
    "codeRepositoryId",
    "pullRequestNumber",
];

/// The arguments `watch_pull_request_in_production` takes (`assertAllowedKeys`).
const WATCH_PULL_REQUEST_ARGUMENTS: [&str; 29] = [
    "pullRequestUrl",
    "codeRepositoryId",
    "pullRequestNumber",
    "checkType",
    "exceptionId",
    "exceptionFingerprint",
    "serviceId",
    "spanName",
    "incidentId",
    "alertId",
    "monitorIds",
    "insightId",
    "profileFunction",
    "profileFileName",
    "profileType",
    "logKind",
    "logPattern",
    "logSearchText",
    "metricKind",
    "metricName",
    "attributeKey",
    "namePattern",
    "telemetrySignals",
    "telemetryCandidates",
    "title",
    "mergeCommitSha",
    "postVerdictComment",
    "guardrailWatchHours",
    "source",
];

/// `ExternalPullRequestCheckType`.
const EXTERNAL_CHECK_TYPES: [&str; 8] = [
    "Exception",
    "Performance",
    "Recurrence",
    "Telemetry",
    "Profile",
    "LogPattern",
    "MetricHealth",
    "DeployGuardrail",
];

/// `LogPatternFixKind`.
const LOG_PATTERN_FIX_KINDS: [&str; 5] = [
    "ErrorPattern",
    "NoisyPattern",
    "ErrorLogSpike",
    "NoTraceContext",
    "SilentFailures",
];

/// `MetricHealthFixKind`.
const METRIC_HEALTH_FIX_KINDS: [&str; 6] = [
    "HighCardinalityAttribute",
    "HighCardinalityName",
    "HistogramBuckets",
    "MissingMetrics",
    "MissingRequestMetrics",
    "MetricDrift",
];

/// `TelemetryFixSignal`.
const TELEMETRY_FIX_SIGNALS: [&str; 2] = ["Spans", "Logs"];

fn production_verdict_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "pullRequestId": { "type": "string", "description": "Tracked PR UUID." },
            "pullRequestUrl": { "type": "string", "description": "GitHub/GitLab/Forgejo PR URL." },
            "codeRepositoryId": { "type": "string", "description": "CodeRepository UUID." },
            "pullRequestNumber": { "type": "number", "minimum": 1, "description": "PR number." },
        },
        "additionalProperties": false,
    })
}

fn watch_pull_request_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "pullRequestUrl": { "type": "string", "description": "GitHub/GitLab/Forgejo PR URL." },
            "codeRepositoryId": { "type": "string", "description": "CodeRepository UUID." },
            "pullRequestNumber": { "type": "number", "minimum": 1, "description": "PR number." },
            "checkType": { "type": "string", "enum": EXTERNAL_CHECK_TYPES },
            "exceptionId": { "type": "string", "description": "TelemetryException UUID." },
            "exceptionFingerprint": { "type": "string" },
            "serviceId": { "type": "string", "description": "Service UUID." },
            "spanName": { "type": "string", "description": "Span/operation name." },
            "incidentId": { "type": "string", "description": "Incident UUID." },
            "alertId": { "type": "string", "description": "Alert UUID." },
            "monitorIds": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Monitor UUIDs.",
            },
            "insightId": { "type": "string", "description": "AIInsight UUID." },
            "profileFunction": { "type": "string" },
            "profileFileName": { "type": "string" },
            "profileType": { "type": "string" },
            "logKind": { "type": "string", "enum": LOG_PATTERN_FIX_KINDS },
            "logPattern": { "type": "string" },
            "logSearchText": { "type": "string" },
            "metricKind": { "type": "string", "enum": METRIC_HEALTH_FIX_KINDS },
            "metricName": { "type": "string" },
            "attributeKey": { "type": "string" },
            "namePattern": { "type": "string" },
            "telemetrySignals": {
                "type": "array",
                "items": { "type": "string", "enum": TELEMETRY_FIX_SIGNALS },
            },
            "telemetryCandidates": { "type": "array", "items": { "type": "string" } },
            "title": { "type": "string", "maxLength": 100 },
            "mergeCommitSha": { "type": "string" },
            "postVerdictComment": { "type": "boolean" },
            "guardrailWatchHours": { "type": "number", "minimum": 1, "maximum": 168 },
            "source": { "type": "string", "maxLength": 100 },
        },
        "additionalProperties": false,
    })
}

/// Whether JavaScript takes `value` for true: an absent value, `null`, `false`, `0` and `""`
/// are false.
fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => {
            let number = js_number(number);
            number != 0.0 && !number.is_nan()
        }
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `value` as a JavaScript template literal writes it.
fn js_template_text(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number_to_js_string(js_number(number)),
        Some(other) => other.to_string(),
    }
}

/// Copies `key` from `from` when it is there (`key: result.key`).
fn copy_present(to: &mut Map<String, Value>, from: &Map<String, Value>, key: &str) {
    if let Some(value) = from.get(key) {
        to.insert(key.to_owned(), value.clone());
    }
}

/// Copies `key` from `from` when JavaScript takes it for true
/// (`...(result.key ? { key: result.key } : {})`).
fn copy_truthy(to: &mut Map<String, Value>, from: &Map<String, Value>, key: &str) {
    if js_truthy(from.get(key)) {
        copy_present(to, from, key);
    }
}

impl ClosedLoopTools<'_> {
    /// Sends `arguments` to `route` as the caller of `tool`, and answers with the caller and the
    /// route's answer, or with the route's refusal as `mapErrorToApiError` tells it. The tool's
    /// family says whether a read-only credential may run it.
    async fn ask_route(
        &self,
        (tool, family): (&str, ToolFamily),
        ctx: &ToolExecutionContext,
        route: &str,
        arguments: &Map<String, Value>,
    ) -> Result<(ToolCaller, Map<String, Value>), McpToolFailure> {
        let (Some(auth), Some(api)) = (self.auth, self.api) else {
            return Err(McpToolFailure::from(not_run_message(tool)));
        };
        let caller = resolve_caller(auth, ctx, family).await?;
        // `ServerProducts.assertProductIsOn(ProductKey.Code)`, which the watch checks first.
        if family.makes_changes {
            if let Some(products) = self.products {
                if let Some(off) = products.first_off(&[ProductKey::Code]).await {
                    return Err(refusal(403, product_off_message(off)));
                }
            }
        }
        let response = api
            .post_json(route, Value::Object(arguments.clone()), &caller.headers)
            .await
            .map_err(|error| redacted_refusal(500, &error))?;
        if !response.is_success() {
            return Err(route_refusal(&response));
        }
        match response.body {
            Value::Object(answer) => Ok((caller, answer)),
            _ => Err(redacted_refusal(500, "Closed-loop tool execution failed.")),
        }
    }

    /// `get_pull_request_production_verdict` (`handleGetPullRequestProductionVerdict`): where
    /// a pull request followed to production stands, read through its route as the caller.
    async fn get_pull_request_production_verdict(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME,
            &PRODUCTION_VERDICT_ARGUMENTS,
            arguments,
        )?;
        let (caller, result) = self
            .ask_route(
                (GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME, READ_FAMILY),
                ctx,
                PRODUCTION_VERDICT_ROUTE,
                arguments,
            )
            .await?;
        let summary = redact_text(
            result.get("productionSummary").and_then(Value::as_str),
            Some(MAX_SUMMARY_SNIPPET_LENGTH),
        );
        let sub_path = match result.get("codeRepositoryId") {
            repository if js_truthy(repository) => format!(
                "code/repository/{}",
                encode_uri_component(&js_template_text(repository))
            ),
            _ => "code".to_owned(),
        };
        let mut answer = Map::new();
        answer.insert("success".to_owned(), json!(true));
        answer.insert(
            "tool".to_owned(),
            json!(GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME),
        );
        copy_present(&mut answer, &result, "pullRequestId");
        copy_truthy(&mut answer, &result, "codeRepositoryId");
        copy_present(&mut answer, &result, "pullRequestNumber");
        copy_truthy(&mut answer, &result, "pullRequestUrl");
        copy_present(&mut answer, &result, "pullRequestState");
        copy_present(&mut answer, &result, "status");
        for key in ["productionStatus", "productionCheck", "watchMode"] {
            copy_truthy(&mut answer, &result, key);
        }
        if !summary.text.is_empty() {
            answer.insert("productionSummary".to_owned(), json!(summary.text));
        }
        for key in [
            "mergedAt",
            "mergeCommitSha",
            "deployedAt",
            "deployedVersion",
            "deployedCommitSha",
            "productionCheckedAt",
            "verdictCommentUrl",
        ] {
            copy_truthy(&mut answer, &result, key);
        }
        copy_present(&mut answer, &result, "isFinal");
        answer.insert("redactionCount".to_owned(), json!(summary.count));
        // `result.pullRequestNumber ?? result.pullRequestId`.
        let number = match result.get("pullRequestNumber") {
            None | Some(Value::Null) => result.get("pullRequestId"),
            number => number,
        };
        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(format!(
                "PR #{} verdict: {}",
                js_template_text(number),
                js_template_text(result.get("status"))
            )),
        )]);
        if let Some(url) = dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        answer.insert("citation".to_owned(), Value::Object(citation));
        Ok(Value::Object(answer))
    }

    /// `watch_pull_request_in_production` (`handleWatchPullRequestInProduction`): a pull
    /// request registered through its route, as the caller, to be followed through its merge and
    /// deploy to a production verdict.
    async fn watch_pull_request_in_production(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME,
            &WATCH_PULL_REQUEST_ARGUMENTS,
            arguments,
        )?;
        let (caller, result) = self
            .ask_route(
                (WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME, FAMILY),
                ctx,
                WATCH_PULL_REQUEST_ROUTE,
                arguments,
            )
            .await?;
        let summary = redact_text(
            result.get("productionSummary").and_then(Value::as_str),
            Some(MAX_SUMMARY_SNIPPET_LENGTH),
        );
        let mut answer = Map::new();
        answer.insert("success".to_owned(), json!(true));
        answer.insert(
            "tool".to_owned(),
            json!(WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME),
        );
        for key in ["pullRequestId", "codeRepositoryId", "pullRequestNumber"] {
            copy_present(&mut answer, &result, key);
        }
        copy_truthy(&mut answer, &result, "pullRequestUrl");
        copy_present(&mut answer, &result, "pullRequestState");
        copy_present(&mut answer, &result, "status");
        copy_truthy(&mut answer, &result, "productionStatus");
        for key in [
            "productionCheck",
            "watchMode",
            "postVerdictComment",
            "alreadyRegistered",
        ] {
            copy_present(&mut answer, &result, key);
        }
        if !summary.text.is_empty() {
            answer.insert("productionSummary".to_owned(), json!(summary.text));
        }
        copy_truthy(&mut answer, &result, "mergedAt");
        copy_truthy(&mut answer, &result, "mergeCommitSha");
        answer.insert("redactionCount".to_owned(), json!(summary.count));
        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(format!(
                "Watching PR #{} ({})",
                js_template_text(result.get("pullRequestNumber")),
                js_template_text(result.get("productionCheck"))
            )),
        )]);
        let sub_path = format!(
            "code/repository/{}",
            encode_uri_component(&js_template_text(result.get("codeRepositoryId")))
        );
        if let Some(url) = dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        answer.insert("citation".to_owned(), Value::Object(citation));
        Ok(Value::Object(answer))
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

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn arguments(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn parsed(event_type: &str, value: Value) -> Option<ParsedChange> {
        parse_change_event_entry(event_type, &arguments(value))
    }

    #[test]
    fn each_schema_names_the_arguments_its_tool_takes() {
        let tools: [(&str, Value, &[&str]); 11] = [
            (
                RECORD_DEPLOYMENT_TOOL_NAME,
                record_deployment_input_schema(),
                &RECORD_DEPLOYMENT_ARGUMENTS,
            ),
            (
                LIST_AI_INSIGHTS_TOOL_NAME,
                list_ai_insights_input_schema(),
                &LIST_AI_INSIGHTS_ARGUMENTS,
            ),
            (
                LIST_CODE_TASKS_TOOL_NAME,
                list_code_tasks_input_schema(),
                &LIST_CODE_TASKS_ARGUMENTS,
            ),
            (
                LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME,
                list_suggestions_input_schema(),
                &LIST_SUGGESTIONS_ARGUMENTS,
            ),
            (
                CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME,
                confirm_or_dismiss_insight_input_schema(),
                &CONFIRM_OR_DISMISS_INSIGHT_ARGUMENTS,
            ),
            (
                START_CODE_TASK_TOOL_NAME,
                start_code_task_input_schema(),
                &START_CODE_TASK_ARGUMENTS,
            ),
            (
                GET_AI_OUTCOMES_TOOL_NAME,
                get_ai_outcomes_input_schema(),
                &GET_AI_OUTCOMES_ARGUMENTS,
            ),
            (
                TRIGGER_RUNBOOK_TOOL_NAME,
                trigger_runbook_input_schema(),
                &TRIGGER_RUNBOOK_ARGUMENTS,
            ),
            (
                GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME,
                production_verdict_input_schema(),
                &PRODUCTION_VERDICT_ARGUMENTS,
            ),
            (
                WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME,
                watch_pull_request_input_schema(),
                &WATCH_PULL_REQUEST_ARGUMENTS,
            ),
            (
                TRIGGER_WORKFLOW_TOOL_NAME,
                trigger_workflow_input_schema(),
                &TRIGGER_WORKFLOW_ARGUMENTS,
            ),
        ];
        for (tool, schema, arguments) in tools {
            let mut named: Vec<&str> = schema["properties"]
                .as_object()
                .map(|properties| properties.keys().map(String::as_str).collect())
                .unwrap_or_default();
            named.sort_unstable();
            let mut taken = arguments.to_vec();
            taken.sort_unstable();
            assert_eq!(named, taken, "{tool}");
            assert_eq!(schema["additionalProperties"], json!(false), "{tool}");
        }
        // Every tool listed is one this module runs, and the reverse.
        let listed: Vec<String> = closed_loop_tool_descriptors()
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        assert_eq!(listed.len(), 11);
        assert!(listed.iter().all(|name| is_closed_loop_tool(name)));
    }

    #[test]
    fn a_records_text_is_redacted_where_node_redacted_it() {
        let record = json!({
            "id": "r1",
            "at": "2026-03-18T10:00:00.000Z",
            "summary": "Restarted by jane@example.com with password=hunter2",
            "subject": { "kind": "incident", "id": "i1", "title": "Checkout", "number": 4 },
            "dataSecurityIssue": { "id": "d1", "title": "Bucket is public" },
            "checkId": "public-read",
        });
        let mut count = 0;
        let redacted = redacted_record(&record, &mut count);
        assert!(count >= 2, "{count}");
        assert!(redacted["summary"]
            .as_str()
            .is_some_and(|text| !text.contains("jane@example.com") && !text.contains("hunter2")));
        assert_eq!(redacted["subject"]["title"], "Checkout");
        assert_eq!(redacted["subject"]["number"], 4);
        assert_eq!(redacted["dataSecurityIssue"]["title"], "Bucket is public");
        assert_eq!(redacted["checkId"], "public-read");
        assert!(is_part_outcome("leaks", "foundAfter"));
        assert!(!is_part_outcome("leaks", "confirmed"));
        assert!(!is_part_outcome("investigations", "confirmed"));
    }

    #[test]
    fn a_verdict_is_read_as_node_reads_it() -> TestResult {
        let schema = confirm_or_dismiss_insight_input_schema();
        assert_eq!(schema["required"], json!(["insightId", "verdict"]));
        assert_eq!(
            schema["properties"]["verdict"]["enum"],
            json!(["Confirmed", "Dismissed"])
        );
        let message = |failure: McpToolFailure| failure.message;
        let refusal = |failure: McpToolFailure| (failure.status_code, failure.message);
        let id = "550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(
            read_required_uuid(
                &arguments(json!({ "insightId": format!(" {id} ") })),
                "insightId"
            )
            .map_err(message)?,
            Uuid::parse_str(id)?
        );
        // `readRequiredUuid`: absent, `null` and empty are all missing.
        for missing in [
            json!({}),
            json!({ "insightId": null }),
            json!({ "insightId": "" }),
        ] {
            assert_eq!(
                read_required_uuid(&arguments(missing), "insightId")
                    .err()
                    .map(refusal),
                Some((Some(400), "'insightId' is required.".to_owned()))
            );
        }
        assert_eq!(
            read_optional_enum(
                &arguments(json!({ "verdict": " DISMISSED " })),
                "verdict",
                &INSIGHT_VERDICTS
            )
            .map_err(message)?,
            Some("Dismissed")
        );
        Ok(())
    }

    #[test]
    fn change_events_are_of_no_product() {
        // `ServerProducts.assertRecordTableIsOn(ChangeEvent)` never refuses: should change events
        // become a product's, record_deployment must hold its switch.
        assert!(ou_db_pg::server_products::products_of_record_table(CHANGE_EVENT_TABLE).is_empty());
    }

    #[test]
    fn a_deployment_is_titled_from_its_version() -> TestResult {
        let change = parsed("deployment", json!({ "version": " v1.4.2 " })).ok_or("parsed")?;
        assert_eq!(change.title, "Deploy v1.4.2");
        assert_eq!(change.attributes["service.version"], json!("v1.4.2"));
        // A version given as a number is written as JavaScript writes it.
        let change = parsed("deployment", json!({ "version": 3 })).ok_or("parsed")?;
        assert_eq!(change.title, "Deploy 3");
        // A title given as null is no title; one given blank is one, and refused.
        assert!(parsed("deployment", json!({ "title": null, "version": "v2" })).is_some());
        assert!(parsed("deployment", json!({ "title": "  ", "version": "v2" })).is_none());
        assert!(parsed("deployment", json!({ "title": 5, "version": "v2" })).is_none());
        // Only a deployment is titled from its version.
        assert!(parsed("rollback", json!({ "version": "v1" })).is_none());
        assert!(parsed("deployment", json!({})).is_none());
        Ok(())
    }

    #[test]
    fn attributes_are_strings_of_the_callers_keys_and_never_oneuptimes() -> TestResult {
        let change = parsed(
            "deployment",
            json!({
                "title": "Release",
                "commitSha": "abc1234",
                "attributes": {
                    "team": "payments",
                    "build": 812,
                    "ratio": 0.5,
                    "canary": true,
                    "nested": { "a": 1 },
                    "oneuptime.change.source": "spoofed",
                    " oneuptime.x": "spoofed",
                    "  ": "blank",
                    "vcs.ref.head.revision": "given",
                },
            }),
        )
        .ok_or("parsed")?;
        assert_eq!(
            Value::Object(change.attributes),
            json!({
                "team": "payments",
                "build": "812",
                "ratio": "0.5",
                "canary": "true",
                // The caller's own attribute wins over the field.
                "vcs.ref.head.revision": "given",
            })
        );
        Ok(())
    }

    #[test]
    fn at_most_fifty_attributes_are_kept() -> TestResult {
        let many: Map<String, Value> = (0..60).map(|n| (format!("key-{n:02}"), json!(n))).collect();
        let change = parsed(
            "deployment",
            json!({ "title": "Release", "environment": "prod", "attributes": many }),
        )
        .ok_or("parsed")?;
        // Fifty of the caller's, and the fields beside them.
        assert_eq!(change.attributes.len(), 51);
        assert!(change.attributes.contains_key("key-49"));
        assert!(!change.attributes.contains_key("key-50"));
        assert_eq!(
            change.attributes["deployment.environment.name"],
            json!("prod")
        );
        Ok(())
    }

    #[test]
    fn text_is_cut_where_javascript_cuts_it() -> TestResult {
        let long = format!("{}{}", "a".repeat(499), "\u{1F680}");
        let change = parsed("deployment", json!({ "title": long })).ok_or("parsed")?;
        // Half of the rocket's surrogate pair is cut off; what is left of it is no character.
        assert_eq!(change.title, format!("{}\u{FFFD}", "a".repeat(499)));
        let description = "d".repeat(6000);
        let change = parsed(
            "deployment",
            json!({ "title": "t", "description": format!("  {description}  ") }),
        )
        .ok_or("parsed")?;
        assert_eq!(change.description.len(), 5000);
        Ok(())
    }

    #[test]
    fn a_time_is_read_as_new_date_reads_it() {
        assert_eq!(
            entry_time(Some(&json!("2024-01-15T10:20:30.123Z"))),
            Some(1_705_314_030_123.0)
        );
        assert_eq!(
            entry_time(Some(&json!("2024-01-15"))),
            Some(1_705_276_800_000.0)
        );
        assert_eq!(
            entry_time(Some(&json!(1_705_314_030))),
            Some(1_705_314_030_000.0)
        );
        assert_eq!(
            entry_time(Some(&json!(1_705_314_030_123_i64))),
            Some(1_705_314_030_123.0)
        );
        assert_eq!(entry_time(Some(&json!("not a date"))), None);
        assert_eq!(entry_time(Some(&json!("   "))), None);
        assert_eq!(entry_time(Some(&json!(true))), None);
        assert_eq!(entry_time(None), None);
    }

    #[test]
    fn arguments_are_read_as_node_reads_them() -> TestResult {
        let args =
            arguments(json!({ "eventType": " ROLLBACK ", "serviceId": "", "serviceName": "  " }));
        let message = |failure: McpToolFailure| failure.message;
        assert_eq!(
            read_optional_enum(&args, "eventType", &RECORD_CHANGE_EVENT_TYPES).map_err(message)?,
            Some("rollback")
        );
        assert_eq!(
            read_optional_uuid(&args, "serviceId").map_err(message)?,
            None
        );
        assert_eq!(
            read_optional_string(&args, "serviceName").map_err(message)?,
            None
        );
        // A service's ID in another letter case is the same service's.
        let upper = arguments(json!({ "serviceId": " 550E8400-E29B-41D4-A716-446655440000 " }));
        assert_eq!(
            read_optional_uuid(&upper, "serviceId").map_err(message)?,
            Some(Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000")?)
        );

        let refused =
            |result: Result<(), McpToolFailure>| result.err().map(|f| (f.status_code, f.message));
        assert_eq!(
            refused(read_optional_enum(&arguments(json!({ "eventType": "deploy" })), "eventType", &RECORD_CHANGE_EVENT_TYPES).map(|_| ())),
            Some((Some(400), "Invalid 'eventType': \"deploy\". Expected one of: deployment, config-change, scaling, rollback, feature-flag, custom.".to_owned()))
        );
        assert_eq!(
            refused(read_optional_enum(&arguments(json!({ "eventType": 1 })), "eventType", &RECORD_CHANGE_EVENT_TYPES).map(|_| ())),
            Some((Some(400), "'eventType' must be one of: deployment, config-change, scaling, rollback, feature-flag, custom.".to_owned()))
        );
        assert_eq!(
            refused(
                read_optional_uuid(&arguments(json!({ "serviceId": "svc" })), "serviceId")
                    .map(|_| ())
            ),
            Some((
                Some(400),
                "'serviceId' must be a valid UUID like \"550e8400-e29b-41d4-a716-446655440000\"."
                    .to_owned()
            ))
        );
        assert_eq!(
            refused(
                read_optional_string(&arguments(json!({ "serviceName": 7 })), "serviceName")
                    .map(|_| ())
            ),
            Some((Some(400), "'serviceName' must be a string.".to_owned()))
        );
        assert_eq!(
            refused(assert_allowed_arguments(
                RECORD_DEPLOYMENT_TOOL_NAME,
                &RECORD_DEPLOYMENT_ARGUMENTS,
                &arguments(json!({ "title": "t", "url": "u", "commit": "c" }))
            )),
            Some((
                Some(400),
                "Unexpected argument(s) for 'record_deployment': commit, url.".to_owned()
            ))
        );
        Ok(())
    }

    #[test]
    fn the_answer_links_to_the_projects_dashboard() {
        assert_eq!(
            dashboard_url(
                Some("https://oneuptime.example/dashboard/ "),
                "p-1",
                "/metrics"
            ),
            Some("https://oneuptime.example/dashboard/p-1/metrics".to_owned())
        );
        assert_eq!(dashboard_url(Some("  "), "p-1", "metrics"), None);
        assert_eq!(dashboard_url(None, "p-1", "metrics"), None);
        assert_eq!(encode_uri_component("a b/c?d"), "a%20b%2Fc%3Fd");
        assert_eq!(encode_uri_component("-_.!~*'()"), "-_.!~*'()");
    }

    #[test]
    fn the_insight_types_are_every_one_node_files() {
        let mut ours = INSIGHT_TYPES.to_vec();
        ours.sort_unstable();
        // Every detector of Node's runs on this server.
        let mut theirs: Vec<&str> = ou_ai::insight_scan::PORTED_INSIGHT_TYPES.to_vec();
        theirs.sort_unstable();
        assert_eq!(ours, theirs);
        let schema = list_ai_insights_input_schema();
        assert_eq!(
            schema["properties"]["insightType"]["enum"],
            json!(INSIGHT_TYPES)
        );
        let named: Vec<&str> = schema["properties"]
            .as_object()
            .map(|properties| properties.keys().map(String::as_str).collect())
            .unwrap_or_default();
        let mut allowed = LIST_AI_INSIGHTS_ARGUMENTS.to_vec();
        allowed.sort_unstable();
        let mut named = named;
        named.sort_unstable();
        assert_eq!(named, allowed);
    }

    #[test]
    fn a_page_is_read_as_read_bounded_int_reads_it() {
        let read = |value: Value| read_bounded_int(Some(&value), 20, 1, 50).map_err(|_| ());
        assert_eq!(read_bounded_int(None, 20, 1, 50).ok(), Some(20));
        assert_eq!(read(Value::Null), Ok(20));
        assert_eq!(read(json!(7.9)), Ok(7));
        assert_eq!(read(json!(0)), Ok(1));
        assert_eq!(read(json!(500)), Ok(50));
        assert_eq!(read(json!(-3.5)), Ok(1));
        assert_eq!(read(json!("7")), Err(()));
        assert_eq!(read(json!(true)), Err(()));
    }

    #[test]
    fn text_is_redacted_and_held_to_its_length() {
        let nothing = redact_text(None, Some(10));
        assert_eq!(
            (nothing.text.as_str(), nothing.count, nothing.is_cut),
            ("", 0, false)
        );
        assert_eq!(redact_text(Some(""), None).text, "");
        let kept = redact_text(Some("short"), Some(10));
        assert_eq!((kept.text.as_str(), kept.is_cut), ("short", false));
        // Cut to one fewer than the most, its trailing space dropped, and an ellipsis.
        let cut = redact_text(Some("abcd efghij"), Some(6));
        assert_eq!((cut.text.as_str(), cut.is_cut), ("abcd\u{2026}", true));
        // A secret is taken out as `ToolResultSerializer` takes it out, and counted.
        let raw = "Authorization: Bearer abcdefghijklmnop0123";
        let expected =
            ToolResultSerializer::redact_and_omit_embedded_data(raw, RedactionOptions::default());
        let secret = redact_text(Some(raw), None);
        assert!(
            !secret.text.contains("abcdefghijklmnop0123"),
            "{}",
            secret.text
        );
        assert_eq!(
            (secret.text.as_str(), secret.count),
            (expected.text.as_str(), expected.redaction_count)
        );
        assert!(secret.count >= 1);
    }

    #[test]
    fn evidence_is_redacted_and_kept_as_json_or_cut_as_text() {
        let value = json!({ "count": 42, "service": "checkout" });
        assert_eq!(
            redact_optional_json(Some(&value), 8000),
            (Some(value.clone()), 0, false)
        );
        assert_eq!(redact_optional_json(None, 8000), (None, 0, false));
        assert_eq!(
            redact_optional_json(Some(&json!("text")), 8000),
            (None, 0, false)
        );
        let (cut, _, is_cut) = redact_optional_json(Some(&value), 10);
        assert_eq!((cut, is_cut), (Some(json!("{\"count\":\u{2026}")), true));
    }

    #[test]
    fn a_moment_is_written_as_to_iso_string_writes_it() {
        let row = arguments(json!({
            "plain": "2026-01-02T03:04:05Z",
            "wrapped": { "_type": "DateTime", "value": "2026-01-02T03:04:05.678+00:00" },
            "postgres": "2026-01-02T03:04:05.678+00:00",
            "nothing": null,
            "garbage": "soon",
        }));
        assert_eq!(iso_of(&row, "plain"), json!("2026-01-02T03:04:05.000Z"));
        assert_eq!(iso_of(&row, "nothing"), Value::Null);
        assert_eq!(iso_of(&row, "garbage"), Value::Null);
        assert_eq!(iso_of(&row, "missing"), Value::Null);
        assert_eq!(iso_of(&row, "wrapped"), json!("2026-01-02T03:04:05.678Z"));
        assert_eq!(iso_of(&row, "postgres"), json!("2026-01-02T03:04:05.678Z"));
    }
}
