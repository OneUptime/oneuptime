//! Code-task trigger, runbook/workflow trigger, and PR production-verdict closed-loop tools.

use ou_ai::code_task::{read_task_branch, read_task_message};
use ou_db_pg::ai_run_privacy::{AiRunCondition, AiRunReader};
use ou_db_pg::server_products::{product_off_message, ProductKey};
use ou_db_pg::{find_table, DbError, FindBy, InteractionProps, ScopePredicate};
use ou_model_hooks::cloud_cost_report::holds_any_of;
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::caller::{
    encode_uri_component, refusal, resolve_caller, status_of, ToolCaller, ToolFamily,
};
use crate::catalog::{not_run_message, McpToolFailure, ToolExecutionContext};
use crate::telemetry_tools::credential_headers;
use crate::workflow_runs::WorkflowRunAsk;

/// `record_deployment`: records a deployment or change marker (`handleRecordDeployment`).
use super::*;

// ============================================================================
// `start_code_task` (`handleStartCodeTask`)
// ============================================================================

/// `start_code_task`: asks AI to investigate or fix code in a repository, as Code's own request
/// box asks.
pub const START_CODE_TASK_TOOL_NAME: &str = "start_code_task";

/// The arguments `start_code_task` takes (`assertAllowedKeys`).
pub(super) const START_CODE_TASK_ARGUMENTS: [&str; 6] = [
    "repositoryId",
    "message",
    "baseBranch",
    "incidentId",
    "alertId",
    "aiInsightId",
];

pub(super) fn start_code_task_input_schema() -> Value {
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
    pub(super) async fn sees_insight(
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
    pub(super) async fn start_code_task(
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
// trigger_runbook (`handleTriggerRunbook`)
// ============================================================================

/// `trigger_runbook`.
pub const TRIGGER_RUNBOOK_TOOL_NAME: &str = "trigger_runbook";

/// The arguments `trigger_runbook` takes (`additionalProperties: false`).
pub(super) const TRIGGER_RUNBOOK_ARGUMENTS: [&str; 5] = [
    "runbookId",
    "incidentId",
    "alertId",
    "scheduledMaintenanceId",
    "inputs",
];

/// Who may start a run (`RUNBOOK_EXECUTE_PERMISSIONS`, RunbookExecution's create list).
pub(super) const RUNBOOK_EXECUTE_PERMISSIONS: [&str; 6] = [
    "ProjectOwner",
    "ProjectAdmin",
    "CreateRunbookExecution",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
];

/// A refused start (`RUNBOOK_RUN_REFUSED_MESSAGE`).
pub(super) const RUNBOOK_RUN_REFUSED_MESSAGE: &str =
    "You do not have permission to start runbook executions in this project.";

pub(super) fn trigger_runbook_input_schema() -> Value {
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
    pub(super) async fn trigger_runbook(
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
pub(super) const TRIGGER_WORKFLOW_ARGUMENTS: [&str; 4] = [
    "workflowId",
    "data",
    "isDryRun",
    "failOnUnresolvedReferences",
];

pub(super) fn trigger_workflow_input_schema() -> Value {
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
    pub(super) async fn trigger_workflow(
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
pub(super) const PRODUCTION_VERDICT_ARGUMENTS: [&str; 4] = [
    "pullRequestId",
    "pullRequestUrl",
    "codeRepositoryId",
    "pullRequestNumber",
];

/// The arguments `watch_pull_request_in_production` takes (`assertAllowedKeys`).
pub(super) const WATCH_PULL_REQUEST_ARGUMENTS: [&str; 29] = [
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
pub(super) const EXTERNAL_CHECK_TYPES: [&str; 8] = [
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
pub(super) const LOG_PATTERN_FIX_KINDS: [&str; 5] = [
    "ErrorPattern",
    "NoisyPattern",
    "ErrorLogSpike",
    "NoTraceContext",
    "SilentFailures",
];

/// `MetricHealthFixKind`.
pub(super) const METRIC_HEALTH_FIX_KINDS: [&str; 6] = [
    "HighCardinalityAttribute",
    "HighCardinalityName",
    "HistogramBuckets",
    "MissingMetrics",
    "MissingRequestMetrics",
    "MetricDrift",
];

/// `TelemetryFixSignal`.
pub(super) const TELEMETRY_FIX_SIGNALS: [&str; 2] = ["Spans", "Logs"];

pub(super) fn production_verdict_input_schema() -> Value {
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

pub(super) fn watch_pull_request_input_schema() -> Value {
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
pub(super) fn js_truthy(value: Option<&Value>) -> bool {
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
pub(super) fn js_template_text(value: Option<&Value>) -> String {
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
    pub(super) async fn get_pull_request_production_verdict(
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
    pub(super) async fn watch_pull_request_in_production(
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
