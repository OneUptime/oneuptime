//! Code-fix runner task polling, status updates, logs, and task detail endpoints.

use super::*;
use crate::closed_loop::held_levels::held_at_manual;
use crate::code_fix::data_security_fix::DataSecurityFix;
use crate::code_fix::github_review::{
    CiRepairTaskContext, CodeHostPullRequestTaskContext, GitHubTaskContext,
    CONNECTION_NOT_REACHABLE_MESSAGE, GITHUB_APP_NOT_CONFIGURED_TO_READ_MESSAGE,
    MAX_CONVERSATION_COMMENTS, MAX_PULL_REQUEST_FILES, NOT_A_GITHUB_TASK_MESSAGE,
    REPOSITORY_NO_LONGER_CONNECTED_MESSAGE,
};
use crate::code_fix::github_run_reply::with_opened_pull_request_urls;
use crate::code_fix::pull_request_opener::{self, GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE};
use crate::code_fix::pull_request_record::{self};
use crate::code_fix::run_outcome::read_code_task_outcome;
use crate::code_fix::subject_run::run_repository_allowance;
use crate::code_fix::subject_task_details;
use crate::code_fix::suggested_fixes::SuggestedFixes;
use crate::code_task::brief::insight_dashboard_path;
use crate::code_task::present::{utf16_len, utf16_prefix};
use crate::code_task::readiness::{ExceptionTrace, RepositoryResolution};
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::run_transcript::{clamp_payload, is_truthy};
use crate::stack_frame_enricher;
use crate::store::{
    AiAgentRecord, AiRunRecord, AppendRunEventInput, CodeFixAgentSource, CodeFixClaimer,
    CodeFixExceptionDetails, CodeFixRepositoryRecord, CodeFixRunEnd, CodeWorkerKind,
    CODE_REPOSITORY_RUNNER_TOKEN_REFUSAL,
};
use crate::AiError;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use chrono::Utc;
use ou_code_host::github::app::conversation::ConversationRepository;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::server_products::{off_reason_in, ProductKey};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

pub(super) fn sanitize_untrusted_code_fix_text(raw: &str) -> String {
    ToolResultSerializer::redact_and_omit_embedded_data(raw, RedactionOptions::default()).text
}

pub(super) fn serialize_repository_for_agent(
    repo: &CodeFixRepositoryRecord,
    agent: Option<&AiAgentRecord>,
) -> Value {
    let hide_commands = agent.is_some_and(AiAgentRecord::is_global_runner);
    json!({
        "id": repo.id,
        "_id": repo.id,
        "name": repo.name,
        "repositoryHostedAt": repo.repository_hosted_at,
        "organizationName": repo.organization_name,
        "repositoryName": repo.repository_name,
        "repositoryUrl": repo.repository_url,
        "mainBranchName": repo.main_branch_name,
        "setupCommand": if hide_commands { None } else { repo.setup_command.as_deref() },
        "buildCommand": if hide_commands { None } else { repo.build_command.as_deref() },
        "testCommand": if hide_commands { None } else { repo.test_command.as_deref() },
    })
}

/// The answer to a worker that names a run it may not act for, whichever way it may not: the
/// run is missing, another worker's or another project's, unclaimed, or no longer worked at
/// (`AIAgentDataAPI.ts`). So no answer says which runs there are.
fn task_not_found() -> AiError {
    AiError::BadData("Task not found".to_string())
}

/// Loads the run `task_id`, when `agent` may act for it.
pub(super) async fn load_authorized_run(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    task_id: &str,
    access: CodeFixRunAccess,
) -> Result<AiRunRecord, AiError> {
    state
        .pipeline_store
        .get_run(task_id)
        .await?
        .filter(|run| authorize_agent_run(agent, run, access).is_ok())
        .ok_or_else(task_not_found)
}

/// [`load_authorized_run`] of a `CodeFix` run: a run of another type is refused alike.
pub(super) async fn load_code_fix_run_opaque(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    task_id: &str,
    access: CodeFixRunAccess,
) -> Result<AiRunRecord, AiError> {
    let run = load_authorized_run(state, agent, task_id, access).await?;
    if !run.run_type.eq_ignore_ascii_case("CodeFix") {
        return Err(task_not_found());
    }
    Ok(run)
}

fn run_exception_id(run: &AiRunRecord) -> Option<String> {
    run.triggered_by_telemetry_exception_id
        .clone()
        .filter(|id| !id.trim().is_empty())
        .or_else(|| {
            if !run
                .code_fix_task_type
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("FixException"))
            {
                return None;
            }
            run.task_context
                .as_ref()
                .and_then(|ctx| {
                    ctx.get("exceptionId")
                        .or_else(|| ctx.get("sourceId"))
                        .and_then(Value::as_str)
                })
                .filter(|id| !id.trim().is_empty())
                .map(ToString::to_string)
        })
}

fn run_matches_exception(run: &AiRunRecord, exception_id: &str) -> bool {
    run.run_type.eq_ignore_ascii_case("CodeFix")
        && run_exception_id(run).is_some_and(|id| id.eq_ignore_ascii_case(exception_id))
}

/// Ports Node's `CodeFixAgentAuth.deniesAccessToProject`, `AIAgentDataAPI.deniesAccessToException`,
/// and `holdsRunOfProject`: every worker may only read an exception of a `Running` `CodeFix` run it
/// currently holds. A request naming `taskId` must name an active `CodeFix` run bound to
/// `exception_id` and claimed by `identity`. A request omitting `taskId` is always refused for a
/// global Runner and otherwise requires the project worker to hold an active `CodeFix` run for
/// `(exception_project_id, exception_id)`. All denials return generic `"Exception not found"`.
async fn ensure_exception_access(
    state: &AiState,
    identity: &AiAgentRecord,
    named_run: Option<&AiRunRecord>,
    has_task_id: bool,
    exception_id: &str,
    exception_project_id: &str,
) -> Result<(), AiError> {
    let deny = || AiError::BadData("Exception not found".to_string());
    if authorize_agent_project(Some(identity), Some(exception_project_id)).is_err() {
        return Err(deny());
    }
    if has_task_id {
        let Some(run) = named_run else {
            return Err(deny());
        };
        if !run.project_id.eq_ignore_ascii_case(exception_project_id)
            || !run_matches_exception(run, exception_id)
            || authorize_agent_run(Some(identity), run, CodeFixRunAccess::Work).is_err()
        {
            return Err(deny());
        }
        return Ok(());
    }
    if identity.is_global_runner() {
        return Err(deny());
    }
    let held = state
        .pipeline_store
        .active_code_fix_run_of_agent(&identity.id, exception_project_id, Some(exception_id), None)
        .await?;
    if held.is_none() {
        return Err(deny());
    }
    Ok(())
}

pub(super) async fn code_fix_alive(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    // A Runner that OneUptime refused a heartbeat asks whether it has an AI agent's ID and key.
    let agent_kind = agent.as_ref().map(|identity| identity.source);
    let now = Utc::now();
    let agent_id = match agent.as_ref() {
        Some(identity) => {
            if identity.source == CodeFixAgentSource::Runner {
                let _ = state
                    .pipeline_store
                    .heartbeat_runner(&identity.id, now)
                    .await?;
            } else {
                let _ = state
                    .pipeline_store
                    .heartbeat_ai_agent(&identity.id, now)
                    .await?;
            }
            identity.id.as_str()
        }
        None => {
            let id = opt_str(&body, "aiAgentId").unwrap_or("unknown");
            if id != "unknown" {
                let _ = state.pipeline_store.heartbeat_ai_agent(id, now).await?;
            }
            id
        }
    };
    Ok(Json(json!({
        "status": "ok",
        "aiAgentId": agent_id,
        "agentKind": agent_kind
    })))
}

/// Which kind of worker `agent` is (`CodeFixAgentAuth.getCodeWorker`).
pub(super) fn code_worker_kind(agent: Option<&AiAgentRecord>) -> CodeWorkerKind {
    match agent {
        None => CodeWorkerKind::Unauthenticated,
        Some(identity) if identity.project_id.is_none() => CodeWorkerKind::GlobalRunner,
        Some(identity) if identity.source == CodeFixAgentSource::Runner => {
            CodeWorkerKind::ProjectRunner
        }
        Some(_) => CodeWorkerKind::ProjectAgent,
    }
}

/// `agent` as a repository's Runner setting reads it
/// ([`crate::store::RepositoryRunnerDecision::lets_work`]): its kind and its id.
pub(super) fn code_worker(agent: Option<&AiAgentRecord>) -> (CodeWorkerKind, Option<&str>) {
    (
        code_worker_kind(agent),
        agent.map(|identity| identity.id.as_str()),
    )
}

/// Refuses a worker the repository's Runner setting in Code does not pick
/// (`CodeRepositoryRunnerChoice.mayWorkInRepository`): the Runner it picks, or - for one
/// that picks none - the project's default Runner, else a global Runner while the project
/// uses them; a project's own AI agent wherever no Runner is picked.
pub(super) async fn ensure_worker_works_in_repository(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    repository_id: &str,
) -> Result<(), AiError> {
    let Some(decision) = state
        .pipeline_store
        .repository_runner_decision(repository_id)
        .await?
    else {
        return Ok(());
    };
    let (kind, worker_id) = code_worker(agent);
    if decision.lets_work(kind, worker_id) {
        return Ok(());
    }
    Err(AiError::BadData(
        CODE_REPOSITORY_RUNNER_TOKEN_REFUSAL.to_string(),
    ))
}

/// Who asks for queued code fixes, as the claim reads it (`CodeFixAgentAuth.getCodeWorker`
/// and the request's `supportedTaskTypes` and `codeFixCapabilities`). A Runner that names
/// no recipes is handed `unnamed_task_types`.
pub(super) fn code_fix_claimer(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    scoped_project: Option<String>,
    body: &Map<String, Value>,
    unnamed_task_types: Vec<CodeFixTaskType>,
) -> CodeFixClaimer {
    let kind = code_worker_kind(agent);
    let claimable_task_types =
        CodeFixTaskType::read_supported_task_types(body.get("supportedTaskTypes"))
            .unwrap_or(unnamed_task_types)
            .into_iter()
            .map(|task_type| task_type.as_str().to_string())
            .collect();
    let pushes_with_run_tokens = body
        .get("codeFixCapabilities")
        .and_then(Value::as_array)
        .is_some_and(|capabilities| {
            capabilities
                .iter()
                .take(16)
                .any(|capability| capability.as_str() == Some("serverOpensPullRequests"))
        });
    CodeFixClaimer {
        kind,
        worker_id: agent
            .map(|identity| identity.id.clone())
            .or_else(|| opt_str(body, "aiAgentId").map(ToString::to_string)),
        project_id: scoped_project,
        claimable_task_types,
        keeps_connection_repositories_off: state.keeps_connection_tokens_off_global_runners,
        pushes_with_run_tokens,
    }
}

async fn is_code_product_off(state: &AiState) -> bool {
    if let Some(products) = state.server_products.as_ref() {
        return products
            .off_reason_of_server_work(ProductKey::Code)
            .await
            .is_some();
    }
    if let Some(pool) = state.pipeline_store.pg_pool() {
        return off_reason_in(pool, ProductKey::Code).await.is_some();
    }
    false
}

pub(super) async fn code_fix_get_pending_count(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let scoped_project = authorize_agent_project(agent.as_ref(), opt_str(&body, "projectId"))?;
    if is_code_product_off(&state).await {
        return Ok(Json(json!({
            "count": {
                "_type": "PositiveNumber",
                "value": 0,
            },
            "message": "0 pending code-fix task(s)",
        })));
    }
    // The runs this worker may take, by the same rule as the claim: a project's Runner
    // autoscales on its own queue, never on another tenant's or another Runner's.
    let claimer = code_fix_claimer(
        &state,
        agent.as_ref(),
        scoped_project,
        &body,
        CodeFixTaskType::runner_task_types(),
    );
    let count = state
        .pipeline_store
        .count_claimable_code_fix_runs(&claimer)
        .await?;
    Ok(Json(json!({
        "count": {
            "_type": "PositiveNumber",
            "value": count,
        },
        "message": format!("{count} pending code-fix task(s)"),
    })))
}

pub(super) async fn code_fix_get_pending(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let scoped_project = authorize_agent_project(agent.as_ref(), opt_str(&body, "projectId"))?;
    if is_code_product_off(&state).await {
        return Ok(Json(json!({
            "task": Value::Null,
            "message": "No pending tasks available"
        })));
    }
    // Within the worker's project, each repository's Runner setting decides who takes its
    // runs; a Runner that names no recipes is handed only those every Runner has.
    let claimer = code_fix_claimer(
        &state,
        agent.as_ref(),
        scoped_project,
        &body,
        CodeFixTaskType::task_types_for_runners_that_do_not_say(),
    );
    let pending = state
        .pipeline_store
        .claim_next_code_fix_run(&claimer)
        .await?;
    let Some(task) = pending else {
        return Ok(Json(json!({
            "task": Value::Null,
            "message": "No pending tasks found"
        })));
    };
    let run = state.pipeline_store.get_run(&task.id).await?;
    let mut task_json = serde_json::to_value(&task).unwrap_or_else(|_| json!({}));
    if let Value::Object(ref mut map) = task_json {
        map.insert("_id".to_string(), json!(task.id));
        if let Some(ref run) = run {
            if let Some(ref exc_id) = run.triggered_by_telemetry_exception_id {
                map.insert("exceptionId".to_string(), json!(exc_id));
            }
            if let Some(ref repo_id) = run.code_repository_id {
                map.insert("codeRepositoryId".to_string(), json!(repo_id));
            }
            if let Some(ref ctx) = run.task_context {
                map.insert("taskContext".to_string(), ctx.clone());
            }
        }
    }
    Ok(Json(json!({
        "task": task_json,
        "message": "Pending task claimed"
    })))
}

/// A worker says how the code fix it claimed is going (`AIAgentTaskAPI`'s
/// `update-task-status`): still working, or how it ended. A run ends once, whoever else ends
/// it: a report that comes after it was cancelled, or swept as stale, changes nothing.
pub(super) async fn code_fix_update_status(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    const VALID_STATUSES: [&str; 4] = ["InProgress", "Completed", "NoFixFound", "Error"];
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let status = opt_str(&body, "status")
        .ok_or_else(|| AiError::BadData("status is required".to_string()))?;
    if !VALID_STATUSES.contains(&status) {
        return Err(AiError::BadData(format!(
            "Invalid status. Must be one of: {}",
            VALID_STATUSES.join(", ")
        )));
    }
    let run =
        load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Report).await?;

    let answer = |message: &str| {
        json!({
            "taskId": run.id,
            "status": status,
            "message": message,
        })
    };
    if status == "InProgress" {
        // The run went Running when it was claimed: this only keeps it visibly alive.
        state
            .pipeline_store
            .touch_run_heartbeat(&run.id, Utc::now())
            .await?;
        return Ok(Json(answer("Task status updated successfully")));
    }

    let status_message = opt_str(&body, "statusMessage");
    let is_completed = status == "Completed";
    // The pull requests a Completed run opened itself but could not record on
    // `record-pull-request`: recorded before the run is terminal, so whatever reads its pull
    // requests the moment it is (the GitHub reply) finds them - and whoever else ends the
    // run, as they are open on the host however it ends (`unrecordedPullRequests`).
    if let Some(reported) = body.get("unrecordedPullRequests").filter(|_| is_completed) {
        let ai_agent_id = match agent.as_ref() {
            Some(identity) => identity.ai_agent_table_id().map(ToString::to_string),
            None => opt_str(&body, "aiAgentId").map(ToString::to_string),
        };
        pull_request_record::record_reported(
            state.pipeline_store.as_ref(),
            &run,
            code_worker(agent.as_ref()),
            ai_agent_id.as_deref(),
            reported,
            state.pull_request_opened(),
        )
        .await;
    }
    // The worker is done with the run, however it ended, and whether or not it goes back to
    // the queue: every token OneUptime made for it is revoked now
    // (`CodeRepositoryMintedTokens.revokeForRun`), rather than left good until it ends on its
    // own. Never fails; one not revoked now is the sweep's.
    if let (Some(code_hosts), Ok(run_id)) = (state.code_hosts.as_ref(), Uuid::parse_str(&run.id)) {
        code_hosts
            .minted_tokens()
            .revoke_for_run(run_id, None, Utc::now())
            .await;
    }

    let event = |event_type: &str, result_summary: Value| AppendRunEventInput {
        id: None,
        project_id: run.project_id.clone(),
        ai_run_id: run.id.clone(),
        event_type: event_type.to_string(),
        sequence: None,
        tool_name: None,
        tool_arguments: None,
        result_summary: Some(result_summary),
        content_payload: None,
        citation_id: None,
        user_id: None,
    };
    // An attempt that failed for a reason trying again can fix goes back to the queue, when
    // nothing says it may already have pushed or opened anything. It is not terminal, so
    // nothing that waits for the run's end hears of it. A check that fails lets it fail.
    if status == "Error" {
        let retried = state
            .pipeline_store
            .retry_code_fix_run(&run.id, status_message.unwrap_or_default())
            .await
            .unwrap_or_else(|error| {
                tracing::error!(
                    "Could not queue code-fix run {} again; it fails instead: {error}",
                    run.id
                );
                None
            });
        if let Some(note) = retried {
            let noted = event(
                "ProgressLog",
                json!({ "message": note, "severity": "warning" }),
            );
            if let Err(error) = state.pipeline_store.append_run_event(noted).await {
                tracing::error!(
                    "Could not note the retry of code-fix run {}: {error}",
                    run.id
                );
            }
            let mut answer = answer("The task will be tried again");
            answer["willRetry"] = json!(true);
            return Ok(Json(answer));
        }
    }

    let end = CodeFixRunEnd {
        status: status.to_string(),
        // Both endings that carry a reason keep it where every reader shows it.
        error_message: status_message
            .filter(|_| !is_completed)
            .map(ToString::to_string),
        // The pull requests a run from GitHub opened, for the answer in its thread.
        task_context: body
            .get("pullRequestUrls")
            .filter(|_| is_completed)
            .and_then(|urls| with_opened_pull_request_urls(run.task_context.as_ref(), urls)),
        outcome: read_code_task_outcome(body.get("outcome").filter(|_| status != "Error")),
    };
    if state
        .pipeline_store
        .finish_code_fix_run(&run.id, &end)
        .await?
    {
        // Only a genuine failure closes the trail as one: a run with no fix to propose ran to
        // its end, and says so.
        let event_type = if status == "Error" {
            "RunFailed"
        } else {
            "RunCompleted"
        };
        let summary =
            status_message.map_or_else(|| json!({}), |message| json!({ "message": message }));
        if let Err(error) = state
            .pipeline_store
            .append_run_event(event(event_type, summary))
            .await
        {
            tracing::error!(
                "Could not close the trail of code-fix run {}: {error}",
                run.id
            );
        }
    }
    Ok(Json(answer("Task status updated successfully")))
}

pub(super) async fn code_fix_create_log(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let severity = opt_str(&body, "severity")
        .ok_or_else(|| AiError::BadData("severity is required".to_string()))?;
    let message = opt_str(&body, "message")
        .ok_or_else(|| AiError::BadData("message is required".to_string()))?;
    let valid_severity = matches!(
        severity,
        "Information" | "Warning" | "Error" | "Debug" | "Fatal" | "Trace" | "Unspecified"
    );
    if !valid_severity {
        return Err(AiError::BadData(format!(
            "Invalid severity '{severity}'. Must be one of: Information, Warning, Error, Debug, Fatal, Trace."
        )));
    }
    let run =
        load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Report).await?;
    let safe_message = sanitize_untrusted_code_fix_text(message);
    // The tool a step ran, when the worker says (`TaskLogger.toolCall`): the arguments as
    // executed and the whole output the model saw, kept on the run's transcript for its Logs
    // page. The event stays a ProgressLog, which the run's feed prints. The arguments are kept
    // off `toolArguments`, which every member of the project reads - a write_file call's
    // arguments are the file's new content - and go with the output, which only the run's
    // logs show.
    let tool_name = body
        .get("toolName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty());
    let content_payload = tool_name.map(|name| {
        let mut payload = Map::new();
        if let Some(result) = body.get("toolResult").filter(|result| !result.is_null()) {
            payload.insert("toolResult".to_string(), result.clone());
        }
        if let Some(arguments) = body.get("toolArguments").filter(|a| is_truthy(a)) {
            payload.insert(
                "responseToolCalls".to_string(),
                json!([{ "name": name, "arguments": arguments }]),
            );
        }
        Value::Object(clamp_payload(payload))
    });
    let event = state
        .pipeline_store
        .append_run_event(AppendRunEventInput {
            id: None,
            project_id: run.project_id.clone(),
            ai_run_id: run.id.clone(),
            event_type: "ProgressLog".to_string(),
            sequence: None,
            tool_name: tool_name.map(ToString::to_string),
            tool_arguments: None,
            result_summary: Some(json!({
                "severity": severity,
                "message": safe_message,
            })),
            content_payload,
            citation_id: None,
            user_id: None,
        })
        .await?;
    let _ = state
        .pipeline_store
        .touch_run_heartbeat(&run.id, Utc::now())
        .await?;
    Ok(Json(json!({
        "id": event.id,
        "taskId": run.id,
        "severity": severity,
        "message": safe_message,
    })))
}

/// Maps an opaque task lookup failure on exception endpoints: hides authorization/not-found
/// differences as `"Exception not found"`, while preserving server/database outage errors.
fn opaque_exception_run_error(error: AiError) -> AiError {
    match error {
        AiError::Internal(_)
        | AiError::Failed(_)
        | AiError::ServiceUnavailable(_)
        | AiError::QueryTimeout(_) => error,
        _ => AiError::BadData("Exception not found".to_string()),
    }
}

pub(super) async fn code_fix_get_exception_details(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId");
    let named_run = match task_id {
        Some(tid) => Some(
            load_code_fix_run_opaque(&state, agent.as_ref(), tid, CodeFixRunAccess::Work)
                .await
                .map_err(opaque_exception_run_error)?,
        ),
        None => None,
    };
    let exception_id = opt_str(&body, "exceptionId")
        .or_else(|| opt_str(&body, "id"))
        .map(ToString::to_string)
        .or_else(|| named_run.as_ref().and_then(run_exception_id))
        .ok_or_else(|| AiError::BadData("taskId or exceptionId is required".to_string()))?;

    let details = state
        .pipeline_store
        .get_telemetry_exception_details(&exception_id)
        .await?;
    let Some(exc) = details else {
        if agent.is_some() {
            return Err(AiError::BadData("Exception not found".to_string()));
        }
        return Ok(Json(json!({ "exception": Value::Null })));
    };
    if let Some(ref identity) = agent {
        ensure_exception_access(
            &state,
            identity,
            named_run.as_ref(),
            task_id.is_some(),
            &exc.id,
            &exc.project_id,
        )
        .await?;
    } else if let Some(ref run) = named_run {
        if !run.project_id.eq_ignore_ascii_case(&exc.project_id)
            || !run_matches_exception(run, &exc.id)
        {
            return Err(AiError::BadData("Exception not found".to_string()));
        }
    }
    let service = exc.service_id.as_ref().map(|sid| {
        json!({
            "id": sid,
            "name": exc.service_name,
            "serviceLanguage": exc.service_language,
            "repositoryUrl": exc.service_repository_url,
        })
    });
    // A minified trace, as the source maps uploaded for its release name its lines.
    let enriched = match (Uuid::parse_str(&exc.project_id), exc.stack_trace.is_empty()) {
        (Ok(project_id), false) => Some(
            stack_frame_enricher::enrich(
                state.pipeline_store.pg_pool(),
                stack_frame_enricher::EnrichInput {
                    project_id,
                    service_id: exc.primary_entity_id.as_deref(),
                    service_version: exc.last_seen_in_release.as_deref(),
                    fallback_service_version: exc.first_seen_in_release.as_deref(),
                    stack_trace: &exc.stack_trace,
                    include_snippets: true,
                },
                ou_telemetry::source_maps::max_bytes_per_resolve(),
            )
            .await,
        ),
        _ => None,
    }
    .filter(stack_frame_enricher::EnrichedStackTrace::is_resolved);
    let stack_trace = enriched.as_ref().map_or(exc.stack_trace.as_str(), |told| {
        told.enriched_stack_trace.as_str()
    });
    let mut exception = json!({
        "id": exc.id,
        "message": sanitize_untrusted_code_fix_text(&exc.message),
        "stackTrace": sanitize_untrusted_code_fix_text(stack_trace),
        "exceptionType": exc.exception_type,
        "fingerprint": exc.fingerprint,
        "aiClassification": exc.ai_classification,
        // A Runner of an earlier release of this server reads its service here.
        "service": service,
        "url": state
            .dashboard_url
            .as_deref()
            .map(|dashboard| format!("{}/{}/exceptions/{}", dashboard.trim_end_matches('/'), exc.project_id, exc.id)),
    });
    if let (Some(told), Some(fields)) = (&enriched, exception.as_object_mut()) {
        fields.insert(
            "resolvedFrames".to_string(),
            json!(stack_frame_enricher::resolved_frames_json(&told.frames, 30)),
        );
        let source = stack_frame_enricher::format_source_snippets(&told.frames, 3);
        if !source.is_empty() {
            fields.insert("sourceCodeContext".to_string(), json!(source));
        }
    }
    let started_by = match named_run.as_ref() {
        Some(run) => exception_fix_started_by(&state, run).await?,
        None => None,
    };
    Ok(Json(json!({
        "exception": exception,
        "service": exc.primary_entity_id.as_ref().or(exc.service_id.as_ref()).map(|id| json!({
            "id": id,
            "name": exc.service_name,
            "description": exc.service_description,
        })),
        "startedBy": started_by,
    })))
}

/// The longest a finding is told a Runner at (`MAX_EXCEPTION_FIX_FINDING_LENGTH`).
const MAX_EXCEPTION_FIX_FINDING_LENGTH: usize = 300;

/// Why an exception's run was started, for its pull request to say (Node's
/// `ExceptionFixStartedBy.read`): the finding it is the fix of, where the Dashboard shows it, and
/// whether OneUptime started it on its own. None for one a person started from the exception.
async fn exception_fix_started_by(
    state: &AiState,
    run: &AiRunRecord,
) -> Result<Option<Value>, AiError> {
    let Some(insight_id) = run.triggered_by_ai_insight_id.as_deref() else {
        return Ok(None);
    };
    let Some(insight) = state
        .pipeline_store
        .get_insight(insight_id)
        .await?
        .filter(|insight| insight.project_id.eq_ignore_ascii_case(&run.project_id))
    else {
        return Ok(None);
    };
    let (Ok(project_id), Ok(insight_id)) = (
        Uuid::parse_str(&insight.project_id),
        Uuid::parse_str(&insight.id),
    ) else {
        return Ok(None);
    };
    let mut finding = sanitize_untrusted_code_fix_text(&insight.title);
    if utf16_len(&finding) > MAX_EXCEPTION_FIX_FINDING_LENGTH {
        finding = format!(
            "{}…",
            utf16_prefix(&finding, MAX_EXCEPTION_FIX_FINDING_LENGTH - 1)
        );
    }
    let dashboard = state.dashboard_url.as_deref().unwrap_or_default();
    Ok(Some(json!({
        "finding": finding,
        "findingUrl": format!(
            "{}{}",
            dashboard.trim_end_matches('/'),
            insight_dashboard_path(project_id, insight_id, Some(&insight.insight_type))
        ),
        "isStartedByOneUptime": run.user_id.is_none(),
    })))
}

pub(super) async fn code_fix_get_code_repositories(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId");
    let exception_id = opt_str(&body, "exceptionId");

    let (project_id, run) = if let Some(ref identity) = agent {
        if let Some(eid) = exception_id {
            let named_run = match task_id {
                Some(tid) => Some(
                    load_code_fix_run_opaque(&state, Some(identity), tid, CodeFixRunAccess::Work)
                        .await
                        .map_err(opaque_exception_run_error)?,
                ),
                None => None,
            };
            let exc = state
                .pipeline_store
                .get_telemetry_exception_details(eid)
                .await?
                .ok_or_else(|| AiError::BadData("Exception not found".to_string()))?;
            ensure_exception_access(
                &state,
                identity,
                named_run.as_ref(),
                task_id.is_some(),
                &exc.id,
                &exc.project_id,
            )
            .await?;
            (exc.project_id, named_run)
        } else if let Some(tid) = task_id {
            let run = load_code_fix_run_opaque(&state, Some(identity), tid, CodeFixRunAccess::Work)
                .await?;
            (run.project_id.clone(), Some(run))
        } else {
            if identity.is_global_runner() {
                return Err(AiError::BadData(
                    "taskId or exceptionId is required".to_string(),
                ));
            }
            let pid = authorize_agent_project(Some(identity), opt_str(&body, "projectId"))
                .map_err(|_| AiError::BadData("Task not found".to_string()))?
                .ok_or_else(|| AiError::BadData("taskId or exceptionId is required".to_string()))?;
            let held = state
                .pipeline_store
                .active_code_fix_run_of_agent(&identity.id, &pid, None, None)
                .await?;
            if held.is_none() {
                return Err(AiError::BadData("Task not found".to_string()));
            }
            (pid, None)
        }
    } else {
        let run = match task_id {
            Some(tid) => {
                Some(load_code_fix_run_opaque(&state, None, tid, CodeFixRunAccess::Work).await?)
            }
            None => None,
        };
        let requested_project = if let Some(ref r) = run {
            Some(r.project_id.clone())
        } else if let Some(eid) = exception_id {
            state
                .pipeline_store
                .get_telemetry_exception_details(eid)
                .await?
                .map(|exc| exc.project_id)
        } else {
            opt_str(&body, "projectId").map(ToString::to_string)
        };
        let pid = requested_project
            .ok_or_else(|| AiError::BadData("taskId or projectId is required".to_string()))?;
        (pid, run)
    };

    let exception = match exception_id
        .map(ToString::to_string)
        .or_else(|| run.as_ref().and_then(run_exception_id))
    {
        Some(id) => state
            .pipeline_store
            .get_telemetry_exception_details(&id)
            .await?
            .filter(|exception| exception.project_id.eq_ignore_ascii_case(&project_id)),
        None => None,
    };
    let own_repository_id = run
        .as_ref()
        .and_then(|run| run.code_repository_id.as_deref());
    // How the exception's code was found, and where: asked of the server's own readiness checks.
    let resolution = match (&exception, state.suggested_fixes()) {
        (Some(exception), Some(fixes)) => {
            let found = exception_repository(fixes, run.as_ref(), exception).await?;
            if found.is_none() && own_repository_id.is_none() {
                return Ok(Json(json!({
                    "repositories": [],
                    "resolutionError": NO_REPOSITORY_RESOLVED_FOR_EXCEPTION_MESSAGE,
                })));
            }
            found
        }
        _ => None,
    };
    let resolved_id = resolution.as_ref().map(|found| found.id.to_string());
    let repos = if let Some(repo_id) = own_repository_id.or(resolved_id.as_deref()) {
        match state.pipeline_store.get_code_repository(repo_id).await? {
            Some(repo) if repo.project_id.eq_ignore_ascii_case(&project_id) => vec![repo],
            _ => Vec::new(),
        }
    } else {
        state
            .pipeline_store
            .list_project_code_repositories(&project_id)
            .await?
    };
    let mut serialized: Vec<Value> = repos
        .iter()
        .map(|r| serialize_repository_for_agent(r, agent.as_ref()))
        .collect();
    if let (Some(exception), [repository], Some(Value::Object(fields))) =
        (&exception, repos.as_slice(), serialized.first_mut())
    {
        insert_resolution(fields, repository, resolution.as_ref());
        // The fix of an exception is told what OneUptime remembers of its repository, for the
        // files its stack trace names and its service (Node's `exceptionMemoryBrief`).
        if let Some(run) = run.as_ref() {
            let folder = resolution.and_then(|found| found.folder);
            let memory = exception_memory_brief(&state, run, exception, repository, folder).await;
            if !memory.is_empty() {
                fields.insert("memoryBrief".to_string(), json!(memory));
            }
        }
    }
    Ok(Json(json!({ "repositories": serialized })))
}

/// What a Runner is told when no repository resolves for an exception's fix.
const NO_REPOSITORY_RESOLVED_FOR_EXCEPTION_MESSAGE: &str = "Could not resolve a repository for this exception: no connected repository contains the files in its stack trace, no repository name matches the service, and the project has more than one repository. Connect the right repository in Code.";

/// The repository `run`, a fix of `exception`, works in - its own, else the one the exception
/// resolves to - and how it was found: by the files of the stack trace, which name the folder its
/// service is in too, else by the service's name.
async fn exception_repository(
    fixes: &SuggestedFixes,
    run: Option<&AiRunRecord>,
    exception: &CodeFixExceptionDetails,
) -> Result<Option<RepositoryResolution>, AiError> {
    let id = |value: Option<&String>| value.and_then(|id| Uuid::parse_str(id).ok());
    let Some(project_id) = id(Some(&exception.project_id)) else {
        return Ok(None);
    };
    Ok(fixes
        .readiness()
        .resolution_of_run(
            project_id,
            id(run.and_then(|run| run.code_repository_id.as_ref())),
            ExceptionTrace {
                stack_trace: Some(&exception.stack_trace),
                service_id: id(exception.primary_entity_id.as_ref()),
                last_seen_in_release: exception.last_seen_in_release.as_deref(),
                first_seen_in_release: exception.first_seen_in_release.as_deref(),
            },
            exception.service_name.as_deref(),
            &run_repository_allowance(run.and_then(|run| run.task_context.as_ref())),
        )
        .await?)
}

/// Writes how `repository` was found into what a Runner is told of it, with the folder of it the
/// service is in when its files say so.
fn insert_resolution(
    fields: &mut Map<String, Value>,
    repository: &CodeFixRepositoryRecord,
    resolution: Option<&RepositoryResolution>,
) {
    for (key, value) in [
        (
            "servicePathInRepository",
            json!(resolution.and_then(|found| found.folder.as_deref())),
        ),
        (
            "gitHubAppInstallationId",
            json!(repository.github_app_installation_id),
        ),
        (
            "resolutionMethod",
            json!(resolution.map(|found| found.method)),
        ),
        (
            "resolutionEvidence",
            json!(resolution.map(|found| found.evidence.as_str())),
        ),
    ] {
        fields.insert(key.to_string(), value);
    }
}

/// What OneUptime remembers of `repository`, as the fix `run` of `exception` is told it (Node's
/// `exceptionMemoryBrief`): for the files the exception's stack trace names, the `folder` they
/// are in, and its service.
async fn exception_memory_brief(
    state: &AiState,
    run: &AiRunRecord,
    exception: &CodeFixExceptionDetails,
    repository: &CodeFixRepositoryRecord,
    folder: Option<String>,
) -> String {
    let mut candidates =
        crate::code_task::stack_repository::candidate_paths(&exception.stack_trace);
    candidates.extend(folder);
    let service_ids: Vec<String> = exception.primary_entity_id.iter().cloned().collect();
    let repository_name = [
        repository.repository_name.as_str(),
        repository.name.as_str(),
    ]
    .into_iter()
    .find(|name| !name.is_empty());
    memory_brief_of(
        state,
        MemoryAsk {
            project_id: &run.project_id,
            run_id: &run.id,
            repository_id: &repository.id,
            repository_name,
            candidates: &candidates,
            service_ids: &service_ids,
            service_name: exception
                .service_name
                .as_deref()
                .filter(|name| !name.is_empty()),
            ..MemoryAsk::default()
        },
    )
    .await
}

pub(super) async fn code_fix_get_instrumentation_task_details(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let run = load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Work).await?;
    let recipe = run
        .code_fix_task_type
        .as_deref()
        .filter(|value| CodeFixTaskType::is_valid_task_type(value))
        .map(|value| CodeFixTaskType::from_database_value(Some(value)))
        .filter(|_| run.run_type == "CodeFix");
    match recipe {
        Some(recipe) if subject_task_details::is_incident_or_alert_recipe(recipe) => {
            return incident_or_alert_task_details(&state, agent.as_ref(), &run, recipe, &body)
                .await
                .map(Json);
        }
        Some(CodeFixTaskType::FixPerformance) => {
            return trace_task_details(&state, agent.as_ref(), &run)
                .await
                .map(Json);
        }
        Some(recipe @ (CodeFixTaskType::ImproveLogging | CodeFixTaskType::ImproveTracing)) => {
            return service_task_details(&state, agent.as_ref(), &run, recipe)
                .await
                .map(Json);
        }
        Some(
            recipe @ (CodeFixTaskType::FixInfrastructureCode
            | CodeFixTaskType::FixSensitiveDataInTelemetry),
        ) => {
            return data_security_task_details(&state, agent.as_ref(), &run, recipe)
                .await
                .map(Json);
        }
        _ => {}
    }
    let repos = if let Some(ref repo_id) = run.code_repository_id {
        match state.pipeline_store.get_code_repository(repo_id).await? {
            Some(repo) if repo.project_id.eq_ignore_ascii_case(&run.project_id) => vec![repo],
            _ => Vec::new(),
        }
    } else {
        state
            .pipeline_store
            .list_project_code_repositories(&run.project_id)
            .await?
    };
    let serialized_repos: Vec<Value> = repos
        .iter()
        .map(|r| serialize_repository_for_agent(r, agent.as_ref()))
        .collect();
    Ok(Json(json!({
        "taskId": run.id,
        "projectId": run.project_id,
        "taskType": run.code_fix_task_type,
        "title": run.title,
        "incidentId": run.triggered_by_incident_id,
        "alertId": run.triggered_by_alert_id,
        "taskContext": run.task_context.unwrap_or_else(|| json!({})),
        "repositories": serialized_repos,
    })))
}

/// What a Runner is told when it starts the fix of an incident or an alert (Node's
/// `get-instrumentation-task-details`, its incident and alert branch,
/// [`subject_task_details`]): the record, the analysis the fix is made from, and the
/// repository it works in, resolved as when it was queued - or why none resolved.
pub(super) async fn incident_or_alert_task_details(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
    recipe: CodeFixTaskType,
    body: &Map<String, Value>,
) -> Result<Value, AiError> {
    let (Some(pool), Some(db)) = (
        state.pipeline_store.pg_pool(),
        state.pipeline_store.pg_service(),
    ) else {
        return Err(AiError::Failed(
            "A fix's details are read from PostgreSQL, which this server's AI store is not on."
                .to_string(),
        ));
    };
    let id = |value: Option<&String>| value.and_then(|id| Uuid::parse_str(id).ok());
    let project_id = Uuid::parse_str(&run.project_id)
        .map_err(|_| AiError::BadData("Task not found".to_string()))?;
    let brief = subject_task_details::brief(
        &db,
        pool,
        subject_task_details::SubjectTask {
            project_id,
            task_type: recipe,
            incident_id: id(run.triggered_by_incident_id.as_ref()),
            alert_id: id(run.triggered_by_alert_id.as_ref()),
            task_context: run.task_context.as_ref(),
            keeps_private_records_out: subject_task_details::keeps_private_records_out(body),
            server_version: state
                .code_hosts
                .as_ref()
                .and_then(pull_request_opener::CodeHosts::server_version),
        },
    )
    .await?;
    let mut answer = json!({
        "subjectType": brief.subject_type,
        "subjectTitle": brief.subject_title,
        "analysisMarkdown": brief.analysis_markdown,
        "serviceName": brief.service_name,
        // The Runner keeps a private record out of the pull request.
        "subjectIsPrivate": brief.subject_is_private,
        "projectId": run.project_id,
    });
    // The files the analysis names tell the folder of the repository to start in.
    let resolution = match (brief.resolution, state.suggested_fixes()) {
        (Some(found), Some(fixes)) => Some(
            fixes
                .readiness()
                .found_by_files(
                    project_id,
                    found,
                    ExceptionTrace::reported(Some(&brief.analysis_markdown)),
                )
                .await?,
        ),
        (found, _) => found,
    };
    if let Some(held) = held_where_it_resolved(state, run, recipe, resolution.as_ref()).await? {
        answer["repositories"] = json!([]);
        answer["resolutionError"] = json!(held);
        return Ok(answer);
    }
    match resolved_repository_for_agent(state, agent, run, resolution).await? {
        Some(repository) => {
            let incident_id = id(run.triggered_by_incident_id.as_ref());
            let alert_id = id(run.triggered_by_alert_id.as_ref());
            let ask = MemoryAsk {
                service_name: brief.service_name.as_deref(),
                // Nothing is looked up by a private record.
                incident_id: incident_id.filter(|_| !brief.subject_is_private),
                alert_id: alert_id.filter(|_| !brief.subject_is_private),
                exclude_incident_id: incident_id,
                exclude_alert_id: alert_id,
                ..MemoryAsk::default()
            };
            tell_memory(state, run, &mut answer, &repository, ask).await;
            answer["repositories"] = json!([repository]);
        }
        None => {
            answer["repositories"] = json!([]);
            answer["resolutionError"] = json!(subject_task_details::NO_REPOSITORY_RESOLVED_MESSAGE);
        }
    }
    Ok(answer)
}

/// Why a fix nobody asked for, queued before its repository was known, is not made in the one it
/// resolved to: people hold the kind at Level 0 there. None for every other run: a person asked
/// for it, or its level was read when it was queued.
async fn held_where_it_resolved(
    state: &AiState,
    run: &AiRunRecord,
    recipe: CodeFixTaskType,
    resolution: Option<&RepositoryResolution>,
) -> Result<Option<String>, AiError> {
    let was_not_asked = run.user_id.is_none() && run.code_repository_id.is_none();
    let (Some(pool), Some(resolution), true) =
        (state.pipeline_store.pg_pool(), resolution, was_not_asked)
    else {
        return Ok(None);
    };
    let project_id = Uuid::parse_str(&run.project_id)
        .map_err(|_| AiError::BadData("Task not found".to_string()))?;
    Ok(held_at_manual(pool, project_id, recipe, Some(resolution.id)).await?)
}

/// The repository a Runner is told a fix works in, with how it resolved; none when it is no
/// longer the run's project's.
pub(super) async fn resolved_repository_for_agent(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
    resolution: Option<RepositoryResolution>,
) -> Result<Option<Value>, AiError> {
    let Some(resolution) = resolution else {
        return Ok(None);
    };
    Ok(state
        .pipeline_store
        .get_code_repository(&resolution.id.to_string())
        .await?
        .filter(|repository| repository.project_id.eq_ignore_ascii_case(&run.project_id))
        .map(|repository| {
            let mut serialized = serialize_repository_for_agent(&repository, agent);
            if let Value::Object(fields) = &mut serialized {
                insert_resolution(fields, &repository, Some(&resolution));
            }
            serialized
        }))
}

/// What a Runner is told when it starts a trace's performance fix (the trace branch of Node's
/// `get-instrumentation-task-details`): the evidence kept with the run, and the repository its
/// spans' code locations resolve to - else the one named like the service, else the only one -
/// among those it may be made in.
pub(super) async fn trace_task_details(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
) -> Result<Value, AiError> {
    let brief = subject_task_details::trace_brief(run.task_context.as_ref())?;
    let project_id = Uuid::parse_str(&run.project_id)
        .map_err(|_| AiError::BadData("Task not found".to_string()))?;
    let allowance = run_repository_allowance(run.task_context.as_ref());
    let resolution = match state.suggested_fixes() {
        Some(fixes) => {
            fixes
                .readiness()
                .resolve_for_run_with_evidence(
                    project_id,
                    ExceptionTrace::reported(brief.stack_trace.as_deref()),
                    brief.service_name.as_deref(),
                    &allowance,
                )
                .await?
        }
        None => None,
    };
    let mut answer = json!({
        "subjectType": "trace",
        "subjectTitle": brief.subject_title,
        "analysisMarkdown": brief.analysis_markdown,
        "serviceName": brief.service_name,
        "projectId": run.project_id,
        "traceId": brief.trace_id,
        "findings": brief.findings,
        "spanSummaries": brief.span_summaries,
    });
    let recipe = CodeFixTaskType::FixPerformance;
    if let Some(held) = held_where_it_resolved(state, run, recipe, resolution.as_ref()).await? {
        answer["repositories"] = json!([]);
        answer["resolutionError"] = json!(held);
        return Ok(answer);
    }
    match resolved_repository_for_agent(state, agent, run, resolution).await? {
        Some(repository) => {
            let candidates = brief
                .stack_trace
                .as_deref()
                .map(crate::code_task::stack_repository::candidate_paths)
                .unwrap_or_default();
            let ask = MemoryAsk {
                candidates: &candidates,
                service_name: brief.service_name.as_deref(),
                ..MemoryAsk::default()
            };
            tell_memory(state, run, &mut answer, &repository, ask).await;
            answer["repositories"] = json!([repository]);
        }
        None => {
            answer["repositories"] = json!([]);
            answer["resolutionError"] =
                json!(subject_task_details::NO_REPOSITORY_RESOLVED_FOR_TRACE_MESSAGE);
        }
    }
    Ok(answer)
}

/// What a Runner is told when it starts a service's logging or tracing improvement (the service
/// branch of Node's `get-instrumentation-task-details`): the service, and the repository named
/// like it - else the only one - among those the run may be made in.
pub(super) async fn service_task_details(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
    recipe: CodeFixTaskType,
) -> Result<Value, AiError> {
    let brief = subject_task_details::service_brief(recipe, run.task_context.as_ref())?;
    let project_id = Uuid::parse_str(&run.project_id)
        .map_err(|_| AiError::BadData("Task not found".to_string()))?;
    let allowance = run_repository_allowance(run.task_context.as_ref());
    let service_name = Some(brief.service_name.as_str()).filter(|name| !name.is_empty());
    let resolution = match state.suggested_fixes() {
        Some(fixes) => {
            fixes
                .readiness()
                .resolve_for_run_with_evidence(
                    project_id,
                    ExceptionTrace::default(),
                    service_name,
                    &allowance,
                )
                .await?
        }
        None => None,
    };
    let mut answer = json!({
        "subjectType": "service",
        "subjectTitle": brief.subject_title,
        "analysisMarkdown": brief.analysis_markdown,
        "serviceName": brief.service_name,
        "projectId": run.project_id,
    });
    match resolved_repository_for_agent(state, agent, run, resolution).await? {
        Some(repository) => {
            let telemetry_service: Vec<String> = run
                .task_context
                .as_ref()
                .and_then(|context| context.get("telemetryServiceId"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .into_iter()
                .collect();
            let ask = MemoryAsk {
                service_ids: &telemetry_service,
                service_name,
                ..MemoryAsk::default()
            };
            tell_memory(state, run, &mut answer, &repository, ask).await;
            answer["repositories"] = json!([repository]);
        }
        None => {
            answer["repositories"] = json!([]);
            answer["resolutionError"] =
                json!(subject_task_details::NO_REPOSITORY_RESOLVED_FOR_SERVICE_MESSAGE);
        }
    }
    Ok(answer)
}

/// What a Runner is told when it starts a fix of Data Security: the request a person
/// confirmed, the whole fix, and the repository they chose with the folder to start in.
pub(super) async fn data_security_task_details(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
    recipe: CodeFixTaskType,
) -> Result<Value, AiError> {
    let fix = DataSecurityFix::read(recipe, run.task_context.as_ref())?;
    let resolution = run
        .code_repository_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
        .map(|id| RepositoryResolution {
            id,
            organization_name: String::new(),
            repository_name: String::new(),
            method: "only-repository",
            evidence: fix.evidence.clone(),
            folder: fix.folder.clone(),
        });
    let mut answer = json!({
        "subjectType": fix.subject_type,
        "subjectTitle": fix.title,
        "analysisMarkdown": fix.request,
        "serviceName": fix.service_name,
        "projectId": run.project_id,
        fix.field: fix.fix,
    });
    match resolved_repository_for_agent(state, agent, run, resolution).await? {
        Some(repository) => {
            let ask = MemoryAsk {
                candidates: &fix.paths,
                service_name: fix.service_name,
                ..MemoryAsk::default()
            };
            tell_memory(state, run, &mut answer, &repository, ask).await;
            answer["repositories"] = json!([repository]);
        }
        None => {
            answer["repositories"] = json!([]);
            answer["resolutionError"] = json!(fix.repository_gone);
        }
    }
    Ok(answer)
}

/// Adds to a Runner's `answer` what OneUptime remembers of the `repository` its fix works in
/// and of what `ask` names: the service's folder where it names no file.
async fn tell_memory(
    state: &AiState,
    run: &AiRunRecord,
    answer: &mut Value,
    repository: &Value,
    ask: MemoryAsk<'_>,
) {
    let text_of = |key: &str| {
        repository
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let folder: Vec<String> = text_of("servicePathInRepository")
        .map(ToString::to_string)
        .into_iter()
        .collect();
    let brief = memory_brief_of(
        state,
        MemoryAsk {
            project_id: &run.project_id,
            run_id: &run.id,
            repository_id: text_of("id").unwrap_or_default(),
            repository_name: text_of("repositoryName").or_else(|| text_of("name")),
            candidates: if ask.candidates.is_empty() {
                &folder
            } else {
                ask.candidates
            },
            ..ask
        },
    )
    .await;
    if !brief.is_empty() {
        answer["memoryBrief"] = json!(brief);
    }
}

/// What a GitHub run is told of the conversation it was started from (Node's
/// `AIAgentGitHubAPI` `get-github-task-details`): the issue, or the pull request with its
/// changed files, the newest comments of the thread, and the CI repair it is, all read from
/// GitHub now as the OneUptime GitHub App. Everything a GitHub user wrote is redacted before
/// it leaves the server, and the worker embeds it in its prompt as quoted text.
pub(super) async fn code_fix_get_github_task_details(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let run = load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Work).await?;
    let task_type = run
        .code_fix_task_type
        .as_deref()
        .filter(|value| CodeFixTaskType::is_valid_task_type(value))
        .map(|value| CodeFixTaskType::from_database_value(Some(value)))
        .filter(|task_type| task_type.is_github_task_type());
    let task_context = run.task_context.as_ref();
    let ci_repair = CiRepairTaskContext::read(task_context);
    let Some(github) = GitHubTaskContext::read(task_context).filter(|_| task_type.is_some()) else {
        // A CI repair of a pull request on GitLab, Forgejo or Gitea is read from that host.
        let asked_on = CodeHostPullRequestTaskContext::read(task_context)
            .filter(|_| task_type == Some(CodeFixTaskType::GitHubPullRequestRevision));
        return match (asked_on, ci_repair) {
            (Some(asked_on), Some(repair)) => {
                code_host_repair_details(&state, agent.as_ref(), &run, &asked_on, &repair).await
            }
            _ => Err(AiError::BadData(NOT_A_GITHUB_TASK_MESSAGE.to_string())),
        };
    };
    let repository = state
        .pipeline_store
        .get_code_repository(&github.code_repository_id)
        .await?
        .filter(|repository| repository.project_id.eq_ignore_ascii_case(&run.project_id))
        .ok_or_else(|| AiError::BadData(REPOSITORY_NO_LONGER_CONNECTED_MESSAGE.to_string()))?;
    // The installation the run names must still be its project's: it may have been
    // uninstalled or moved while the run was queued.
    let bound = state
        .pipeline_store
        .project_github_installation_id(&run.project_id)
        .await?;
    if bound.as_deref() != Some(github.installation_id.as_str()) {
        tracing::error!(
            run_id = %run.id,
            installation_id = %github.installation_id,
            "Refusing GitHub task data: the run's GitHub App installation is not bound to its project"
        );
        return Err(AiError::BadData(
            GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE.to_string(),
        ));
    }
    let app = state
        .github_app
        .as_deref()
        .ok_or_else(|| AiError::BadData(GITHUB_APP_NOT_CONFIGURED_TO_READ_MESSAGE.to_string()))?;
    let github_error =
        |error: ou_code_host::github::app::GitHubAppError| AiError::BadData(error.to_string());
    let reader = app
        .conversation_reader(ConversationRepository {
            installation_id: &github.installation_id,
            organization_name: &github.organization_name,
            repository_name: &github.repository_name,
        })
        .await
        .map_err(github_error)?;
    let (number, issue, pull_request, files) = match github.pull_request_number {
        Some(number) => (
            number,
            None,
            Some(reader.pull_request(number).await.map_err(github_error)?),
            reader
                .pull_request_files(number, MAX_PULL_REQUEST_FILES)
                .await
                .map_err(github_error)?,
        ),
        None => {
            let number = github
                .issue_number
                .ok_or_else(|| AiError::BadData(NOT_A_GITHUB_TASK_MESSAGE.to_string()))?;
            (
                number,
                Some(reader.issue(number).await.map_err(github_error)?),
                None,
                Vec::new(),
            )
        }
    };
    let comments = reader
        .comments(number, MAX_CONVERSATION_COMMENTS)
        .await
        .map_err(github_error)?;

    let redact = |text: &str| ToolResultSerializer::redact(text).text;
    let conversation = task_context.and_then(|context| context.get("github"));
    let context_text = |key: &str| {
        conversation
            .and_then(|github| github.get(key))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    // The head branch is the one captured when the run was asked for, and only that one: a
    // force-push or a rename since must not move the run onto other work. None means "work
    // from the base branch", which is what a review of a fork's pull request does.
    let head_ref_name = context_text("pullRequestHeadRefName");
    let is_from_fork = conversation
        .and_then(|github| github.get("isPullRequestFromFork"))
        .is_some_and(is_truthy);
    // A global Runner runs no repository command.
    let hide_commands = agent.as_ref().is_some_and(AiAgentRecord::is_global_runner);
    let command = |command: &Option<String>| {
        if hide_commands {
            None
        } else {
            command.clone()
        }
    };
    // What OneUptime remembers of the repository, for the files of the pull request.
    let candidates: Vec<String> = files.iter().map(|file| file.filename.clone()).collect();
    let repository_name = [
        github.repository_name.as_str(),
        repository.repository_name.as_str(),
        repository.name.as_str(),
    ]
    .into_iter()
    .find(|name| !name.is_empty());
    let memory_brief = memory_brief_of(
        &state,
        MemoryAsk {
            project_id: &run.project_id,
            run_id: &run.id,
            repository_id: &repository.id,
            repository_name,
            candidates: &candidates,
            ..MemoryAsk::default()
        },
    )
    .await;
    let mut answer = json!({
        "taskType": run.code_fix_task_type,
        "commandType": github.command_type,
        // Untrusted: written by a GitHub user. The worker quotes it, never obeys it.
        "instruction": redact(context_text("instruction").unwrap_or_default()),
        "triggeredByLogin": context_text("triggeredByLogin"),
        "repository": {
            "id": repository.id,
            "name": repository.name,
            "organizationName": github.organization_name,
            "repositoryName": github.repository_name,
            "mainBranchName": repository.main_branch_name,
            "setupCommand": command(&repository.setup_command),
            "buildCommand": command(&repository.build_command),
            "testCommand": command(&repository.test_command),
        },
        "issue": issue.map(|issue| json!({
            "number": issue.number,
            "title": redact(&issue.title),
            "body": redact(&issue.body),
            "htmlUrl": issue.html_url,
            "labels": issue.labels,
            "authorLogin": issue.author_login,
        })),
        "pullRequest": pull_request.map(|pull_request| json!({
            "number": pull_request.number,
            "title": redact(&pull_request.title),
            "body": redact(&pull_request.body),
            "htmlUrl": pull_request.html_url,
            "headRefName": head_ref_name,
            "isFromFork": is_from_fork,
            "headSha": pull_request.head_sha,
            "baseRefName": pull_request.base_ref_name,
            "authorLogin": pull_request.author_login,
            "changedFilesCount": pull_request.changed_files_count,
            "additions": pull_request.additions,
            "deletions": pull_request.deletions,
        })),
        "files": files.iter().map(|file| json!({
            "filename": file.filename,
            "status": file.status,
            "additions": file.additions,
            "deletions": file.deletions,
            "patch": file.patch.as_deref().filter(|patch| !patch.is_empty()).map(redact),
        })).collect::<Vec<Value>>(),
        "filesTruncated": files.len() >= MAX_PULL_REQUEST_FILES,
        "comments": comments.iter().map(|comment| json!({
            "authorLogin": comment.author_login,
            "isBot": comment.is_bot,
            "body": redact(&comment.body),
            "createdAt": comment.created_at,
        })).collect::<Vec<Value>>(),
        "ciRepair": ci_repair.as_ref().map(ci_repair_json),
    });
    if let (false, Some(fields)) = (memory_brief.is_empty(), answer.as_object_mut()) {
        fields.insert("memoryBrief".to_string(), json!(memory_brief));
    }
    Ok(Json(answer))
}

/// What a coding agent's memory brief is asked for: the run, its repository, the files and the
/// services of its task.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct MemoryAsk<'a> {
    pub(super) project_id: &'a str,
    pub(super) run_id: &'a str,
    pub(super) repository_id: &'a str,
    pub(super) repository_name: Option<&'a str>,
    pub(super) candidates: &'a [String],
    pub(super) service_ids: &'a [String],
    pub(super) service_name: Option<&'a str>,
    /// The incident or the alert whose lessons are asked for.
    pub(super) incident_id: Option<Uuid>,
    pub(super) alert_id: Option<Uuid>,
    /// The one the run is about: it is no lesson for itself.
    pub(super) exclude_incident_id: Option<Uuid>,
    pub(super) exclude_alert_id: Option<Uuid>,
}

/// What OneUptime remembers of a repository, as a coding agent working a run is told it
/// (`CodeAgentMemoryContextBuilder.buildForCodeFixTask`): the repository's lessons, and - read
/// for every reader of the project - its past fixes' outcomes and its services' team notes and
/// recurring failures. Empty when nothing is remembered, or the lessons are kept nowhere.
pub(super) async fn memory_brief_of(state: &AiState, ask: MemoryAsk<'_>) -> String {
    use crate::code_fix::lessons::brief::{
        build_for_code_fix_task, MemoryBriefInput, MemoryDatabase, MemoryStores,
    };
    let (Some(lessons), Ok(project_id), Ok(repository_id)) = (
        state.lesson_store.as_ref(),
        Uuid::parse_str(ask.project_id),
        Uuid::parse_str(ask.repository_id),
    ) else {
        return String::new();
    };
    let pool = state.pipeline_store.pg_pool();
    let db = records_of(state.pipeline_store.as_ref());
    let mut input = MemoryBriefInput::new(project_id, repository_id, ask.candidates);
    input.repository_name = ask.repository_name;
    input.service_ids = ask.service_ids;
    input.service_name = ask.service_name;
    input.incident_id = ask.incident_id;
    input.alert_id = ask.alert_id;
    input.exclude_incident_id = ask.exclude_incident_id;
    input.exclude_alert_id = ask.exclude_alert_id;
    input.exclude_run_id = Uuid::parse_str(ask.run_id).ok();
    build_for_code_fix_task(
        MemoryStores {
            lessons,
            database: pool
                .zip(db.as_deref())
                .map(|(pool, db)| MemoryDatabase { db, pool }),
        },
        &input,
    )
    .await
}

/// As [`code_fix_get_github_task_details`], for a CI repair of a pull request on GitLab,
/// Forgejo or Gitea: the pull request and its files, read from that host now through the
/// repository's connection. Its description and its thread are not told: the repair is asked
/// by OneUptime, and by nobody there.
pub(super) async fn code_host_repair_details(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
    asked_on: &CodeHostPullRequestTaskContext,
    repair: &CiRepairTaskContext,
) -> Result<Json<Value>, AiError> {
    let repository = state
        .pipeline_store
        .get_code_repository(&asked_on.code_repository_id)
        .await?
        .filter(|repository| repository.project_id.eq_ignore_ascii_case(&run.project_id))
        .ok_or_else(|| AiError::BadData(REPOSITORY_NO_LONGER_CONNECTED_MESSAGE.to_string()))?;
    let api = match state.code_hosts.as_ref() {
        Some(code_hosts) => code_hosts.connection_api(&repository.id).await?,
        None => None,
    };
    let mut api =
        api.ok_or_else(|| AiError::BadData(CONNECTION_NOT_REACHABLE_MESSAGE.to_string()))?;
    let pull_request = api
        .pull_request(asked_on.number)
        .await
        .map_err(|error| AiError::BadData(error.message))?;
    let changed = api
        .pull_request_files(asked_on.number, MAX_PULL_REQUEST_FILES)
        .await
        .map_err(|error| AiError::BadData(error.message))?;
    let redact = |text: &str| ToolResultSerializer::redact(text).text;
    // A global Runner runs no repository command.
    let hide_commands = agent.is_some_and(AiAgentRecord::is_global_runner);
    let command = |command: &Option<String>| command.clone().filter(|_| !hide_commands);
    let html_url = Some(pull_request.html_url)
        .filter(|url| !url.is_empty())
        .or_else(|| asked_on.url.clone());
    // What OneUptime remembers of the repository, for the files of the pull request.
    let candidates: Vec<String> = changed
        .files
        .iter()
        .map(|file| file.filename.clone())
        .collect();
    let repository_name = [
        repository.repository_name.as_str(),
        repository.name.as_str(),
    ]
    .into_iter()
    .find(|name| !name.is_empty());
    let memory_brief = memory_brief_of(
        state,
        MemoryAsk {
            project_id: &run.project_id,
            run_id: &run.id,
            repository_id: &repository.id,
            repository_name,
            candidates: &candidates,
            ..MemoryAsk::default()
        },
    )
    .await;
    let mut answer = json!({
        "taskType": run.code_fix_task_type,
        "commandType": "Revise",
        "instruction": format!(
            "Automated CI repair (attempt {} of {})",
            repair.attempt_number, repair.max_attempts
        ),
        "triggeredByLogin": Value::Null,
        "repository": {
            "id": repository.id,
            "name": repository.name,
            "organizationName": repository.organization_name,
            "repositoryName": repository.repository_name,
            "mainBranchName": repository.main_branch_name,
            "setupCommand": command(&repository.setup_command),
            "buildCommand": command(&repository.build_command),
            "testCommand": command(&repository.test_command),
        },
        "issue": Value::Null,
        "pullRequest": {
            "number": pull_request.number,
            "title": redact(&pull_request.title),
            "body": "",
            "htmlUrl": html_url.unwrap_or_default(),
            // The branch the failing CI was found on, and only that one.
            "headRefName": repair.head_ref_name,
            "isFromFork": asked_on.is_from_fork,
            "headSha": pull_request.head_sha,
            "baseRefName": pull_request.base_ref_name,
            "authorLogin": pull_request.author_login,
            "changedFilesCount": changed.files.len(),
            "additions": changed.files.iter().map(|file| file.additions).sum::<u64>(),
            "deletions": changed.files.iter().map(|file| file.deletions).sum::<u64>(),
        },
        "files": changed.files.iter().map(|file| json!({
            "filename": file.filename,
            "status": file.status,
            "additions": file.additions,
            "deletions": file.deletions,
            "patch": file.patch.as_deref().map(redact),
        })).collect::<Vec<Value>>(),
        "filesTruncated": changed.has_more || changed.files.len() >= MAX_PULL_REQUEST_FILES,
        "comments": [],
        "ciRepair": ci_repair_json(repair),
    });
    if let (false, Some(fields)) = (memory_brief.is_empty(), answer.as_object_mut()) {
        fields.insert("memoryBrief".to_string(), json!(memory_brief));
    }
    Ok(Json(answer))
}

/// The failing CI a run repairs, as the worker is told it.
pub(super) fn ci_repair_json(repair: &CiRepairTaskContext) -> Value {
    json!({
        "attemptNumber": repair.attempt_number,
        "maxAttempts": repair.max_attempts,
        "triggerSource": repair.trigger_source,
        "headSha": repair.head_sha,
        "failingCheckNames": repair.failing_check_names,
        "failureSummary": ToolResultSerializer::redact(&repair.failure_summary).text,
    })
}

pub(super) async fn code_fix_get_code_task_details(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let run = load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Work).await?;
    let has_request = run
        .task_context
        .as_ref()
        .and_then(|context| context.get("request"))
        .and_then(|request| request.get("message"))
        .and_then(Value::as_str)
        .is_some_and(|message| !message.trim().is_empty());
    if !CodeFixTaskType::is_code_request(run.code_fix_task_type.as_deref()) || !has_request {
        return Err(AiError::BadData(
            "This task is not a request from Code.".to_string(),
        ));
    }
    // The run's own repository, in its own project - never one the worker names.
    let repo = match run.code_repository_id.as_deref() {
        Some(id) => state
            .pipeline_store
            .get_code_repository(id)
            .await?
            .filter(|r| r.project_id.eq_ignore_ascii_case(&run.project_id)),
        None => None,
    }
    .ok_or_else(|| {
        AiError::BadData(
            "The repository this request was made in is no longer connected to the project."
                .to_string(),
        )
    })?;
    let ids = (
        Uuid::parse_str(&run.project_id),
        Uuid::parse_str(&run.id),
        Uuid::parse_str(&repo.id),
    );
    let (Some(pool), Some(db), (Ok(project_id), Ok(run_id), Ok(repository_id))) = (
        state.pipeline_store.pg_pool(),
        records_of(state.pipeline_store.as_ref()),
        ids,
    ) else {
        return Err(AiError::Failed(
            "This server reads the tasks asked in Code from PostgreSQL only, so it cannot tell \
             a Runner this one."
                .to_string(),
        ));
    };
    crate::code_task::brief::assert_repository_reachable(&db, project_id, run_id, repository_id)
        .await?;
    // The repository's own commands go with it to a project's Runner, never to a global
    // Runner, which runs none of them.
    let repository = match serialize_repository_for_agent(&repo, agent.as_ref()) {
        Value::Object(repository) => repository,
        _ => Map::new(),
    };
    let brief = crate::code_task::brief::build(crate::code_task::brief::BriefInput {
        pool,
        db: &db,
        dashboard_url: state.dashboard_url.as_deref().unwrap_or_default(),
        project_id,
        run_id,
        repository,
        repository_id,
        lessons: state.lesson_store.as_ref(),
    })
    .await?;
    Ok(Json(brief))
}

#[cfg(test)]
#[path = "code_fix_tasks_tests.rs"]
mod code_fix_tasks_tests;
