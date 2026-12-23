//! Runner ingress (`/runner-ingest/*` and legacy `/runbook-agent-ingest/*`) handlers.

use super::*;
use crate::ai_output::ResourceCommand;
use crate::engine::{
    QueuedRunbookJob, ResolvedJobSecrets, RunnerConnectionStatus, AI_COMMANDS_OFF_CLAIM_MESSAGE,
    AI_COMMANDS_UNCONFIRMED_STOP_MESSAGE,
};
use crate::governance::{
    generate_webhook_secret_key, redact_secret_values, RunbookStepType, RunnerJob, RunnerJobOrigin,
    RunnerJobResult,
};
use crate::js_json::js_text_or_empty;
use crate::kubectl_policy::js_trim;
use crate::variables::{
    get_runbook_job_variable_references, job_uses_runbook_variables, prepare_job_variables,
    PreparedJobVariables, RunbookVariableAccess, RunbookVariableScope,
    REMOVED_CREDENTIAL_COMMAND_REFUSAL, REMOVED_CREDENTIAL_STEP_REFUSAL,
};
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_crypto::timing_safe_equal;
use ou_security::{ComponentKeyKind, WrongKeyRefusal};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

// ============================================================================
// Runner Ingress (`/runner-ingest/*` & legacy `/runbook-agent-ingest/*`)
// ============================================================================

/// A credential a request presents, as Node's ingress middlewares read it:
/// the body's field when the body names one (`body[field] ?? header`), else
/// the header; only a non-empty string is a credential.
pub(super) fn presented_credential(
    headers: &HeaderMap,
    body: &Value,
    field: &str,
    header_name: &str,
) -> Option<String> {
    let presented = match body.get(field) {
        Some(value) if !value.is_null() => value.as_str(),
        _ => headers.get(header_name).and_then(|v| v.to_str().ok()),
    };
    presented.filter(|s| !s.is_empty()).map(ToOwned::to_owned)
}

pub(super) fn record_legacy_agent_if_needed(
    state: &RunbookServerState,
    is_legacy: bool,
    raw_agent_id: Option<&str>,
) {
    if !is_legacy {
        return;
    }
    let label = raw_agent_id.unwrap_or("unknown").to_string();
    let mut seen = state.legacy_agents_seen.write();
    if seen.len() < 1_000 {
        seen.insert(label);
    }
}

/// A caller refused for the different wrong keys it sent for one Runner: 429, when it may try
/// again in `Retry-After`, and what to do (`WrongComponentKeyLimit.answerRefusal`).
pub(super) fn wrong_agent_keys_refusal(refusal: &WrongKeyRefusal) -> Response {
    json_error_with_retry_after(
        StatusCode::TOO_MANY_REQUESTS,
        json!({ "message": ComponentKeyKind::Agent.refusal_message() }),
        refusal.retry_after_seconds,
    )
}

/// Node's `RunnerAuthorization.isAuthorizedAgent`: the Runner's id and key, each refused with
/// a 400 that says what was wrong. A caller may present only so many different wrong keys for
/// one Runner (`WrongComponentKeyLimit`): after that, its requests for that Runner are refused
/// until its window ends, whichever key they carry, before the key is looked up. A Runner that
/// still holds the key it had before a reset sends that one key, so it is never refused for
/// it, and an id no Runner has lets nothing in, so nothing is counted for it.
pub(super) async fn authenticate_runner(
    state: &RunbookServerState,
    client: &ClientAddress,
    headers: &HeaderMap,
    body: &Value,
    is_legacy: bool,
) -> Result<RegisteredRunner, Response> {
    let raw_id = presented_credential(headers, body, "agentId", "x-agent-id");
    record_legacy_agent_if_needed(state, is_legacy, raw_id.as_deref());
    let key = presented_credential(headers, body, "agentKey", "x-agent-key");
    let (Some(raw_id), Some(key)) = (raw_id, key) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "agentId or agentKey is missing",
        ));
    };
    let Ok(id) = Uuid::parse_str(&raw_id) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "agentId is not a valid identifier",
        ));
    };

    let wrong_keys = state.wrong_component_keys();
    let check = wrong_keys
        .check_before_lookup(ComponentKeyKind::Agent, &client.key(), &id.to_string())
        .await
        .map_err(|refusal| wrong_agent_keys_refusal(&refusal))?;
    let found = state.load_runner(id).await;
    let exists = found.is_some();
    let runner = found.filter(|runner| timing_safe_equal(&key, &runner.key));
    if let Some(refusal) = wrong_keys
        .check_component_key(
            &check,
            Some(&key),
            runner.is_some(),
            || async move { exists },
        )
        .await
    {
        return Err(wrong_agent_keys_refusal(&refusal));
    }
    runner.ok_or_else(invalid_runner_credentials)
}

pub(super) fn invalid_runner_credentials() -> Response {
    json_error(StatusCode::BAD_REQUEST, "Invalid agentId or agentKey")
}

/// Node's `KubernetesAiAgentAuthorization` / `ResourceAiAgentAuthorization`:
/// every failure is a 401 (the agent registers again on it), a missing pair
/// saying so and anything else `invalid_message`. An agent's key is never
/// counted: it holds a fresh random key, and a wrong one is answered alike
/// however often it comes.
pub(super) fn parse_ai_agent_credentials(
    headers: &HeaderMap,
    body: &Value,
    invalid_message: &str,
) -> Result<(Uuid, String), Response> {
    let id = presented_credential(headers, body, "agentId", "x-agent-id");
    let key = presented_credential(headers, body, "agentKey", "x-agent-key");
    let (Some(id), Some(key)) = (id, key) else {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            "agentId and agentKey are required.",
        ));
    };
    let uuid =
        Uuid::parse_str(&id).map_err(|_| json_error(StatusCode::UNAUTHORIZED, invalid_message))?;
    Ok((uuid, key))
}

/// What a Runner is told when a job is no longer its own (Node's RunnerIngress).
pub(super) const RUNNER_JOB_LOST_MESSAGE: &str =
    "Job is no longer owned by this agent (lease expired or job terminated).";
/// What an AI agent is told when a job is no longer its own (Node's
/// KubernetesAiAgentIngress / ResourceAiAgentIngress).
pub(super) const AI_AGENT_JOB_LOST_MESSAGE: &str =
    "This job is no longer this agent's (its lease expired or it already ended).";

/// The job a lease route names. Node's AI agent ingresses refuse a malformed
/// id with this 400 (`getJobId`); its Runner ingress hands it to Postgres,
/// which refuses the cast with a 500, so the Runner routes answer as the AI
/// agent routes do.
pub(super) fn parse_job_id(job_id_str: &str) -> Result<Uuid, Response> {
    Uuid::parse_str(job_id_str)
        .map_err(|_| json_error(StatusCode::BAD_REQUEST, "jobId is not a valid job id."))
}

/// Node's `prepareMcpProxyClaim` for a claimed `McpProxy` job: `Err(refusal)` when the job
/// must be failed, `Ok(Some(server))` with the server whose sign-in goes with the job, or
/// `Ok(None)` when it goes without one (a call over stdio, or a server that signs in with
/// nothing).
pub(super) async fn prepare_mcp_proxy_claim(
    state: &RunbookServerState,
    job: &RunnerJob,
) -> Result<Option<ExternalMcpServerConfig>, String> {
    let request = job.payload.as_object();
    let field = |name: &str| request.and_then(|request| request.get(name));
    if field("isConnectionTest").and_then(Value::as_bool) != Some(true) {
        if let Some(store) = &state.pg_store {
            match store.is_project_ai_enabled(job.project_id).await {
                Ok(true) => {}
                Ok(false) => return Err(AI_COMMANDS_OFF_CLAIM_MESSAGE.to_string()),
                Err(error) => {
                    tracing::error!(job_id = %job.job_id, %error, "could not read Enable AI for an MCP proxy job");
                    return Err(MCP_PROXY_AI_UNCONFIRMED_MESSAGE.to_string());
                }
            }
        } else if state
            .engine
            .kill_switch
            .check_allowed(job.project_id, RunnerJobOrigin::AiInvestigation)
            .is_err()
        {
            return Err(AI_COMMANDS_OFF_CLAIM_MESSAGE.to_string());
        }
    }
    let server_id = job.external_mcp_server_id.or_else(|| {
        field("serverId")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id.trim()).ok())
    });
    let Some(server_id) = server_id else {
        return Err(MCP_PROXY_INVALID_SERVER_MESSAGE.to_string());
    };
    let mut server = state.external_mcp_servers.read().get(&server_id).cloned();
    if server.is_none() {
        if let Some(store) = &state.pg_store {
            server = store
                .get_external_mcp_server(server_id, job.project_id)
                .await
                .map_err(|error| {
                    tracing::error!(job_id = %job.job_id, %error, "could not read the External MCP Server of an MCP proxy job");
                    MCP_PROXY_SERVER_NOT_FOUND_MESSAGE.to_string()
                })?;
        }
    }
    let Some(server) = server.filter(|server| server.project_id == job.project_id) else {
        return Err(MCP_PROXY_SERVER_NOT_FOUND_MESSAGE.to_string());
    };
    if !server.is_enabled {
        return Err(MCP_PROXY_SERVER_DISABLED_MESSAGE.to_string());
    }
    // Only a call over private HTTP signs in from here; a stdio server gets its secrets
    // from the Runner's own configuration.
    let transport_mode = field("transportMode").and_then(Value::as_str);
    if transport_mode.is_some_and(|mode| mode != "PrivateHttp") {
        return Ok(None);
    }
    Ok(Some(server))
}

/// Renews the caller's lease on a job. A job it does not hold (missing,
/// another's, ended or its lease run out) is a 404 telling it to stop.
pub(super) async fn job_heartbeat_response(
    state: &RunbookServerState,
    job_id_str: &str,
    owner_id: Uuid,
    lost_message: &str,
) -> Response {
    let job_id = match parse_job_id(job_id_str) {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    let now = Utc::now();
    if let Some(ref store) = state.pg_store {
        match store.get_job(job_id).await {
            Ok(Some((job, assigned))) => {
                if state.engine.get_job(job_id).is_none() {
                    state.engine.upsert_job(job.clone(), assigned);
                }
                match store.heartbeat_job(job_id, owner_id, now).await {
                    Ok(true) => {
                        let _ = state.engine.heartbeat_job(job_id, owner_id, now);
                        // Enable AI, read again while the agent holds the job; unreadable, the
                        // agent is told to stop (`getStopReasonOfHeldJob`).
                        let stop = match state
                            .ai_command_refusal(&job, AiCommandMoment::Heartbeat)
                            .await
                        {
                            Ok(stop) => stop,
                            Err(error) => {
                                tracing::error!(
                                    job_id = %job_id,
                                    %error,
                                    "could not read Enable AI for an AI command its agent holds; telling the agent to stop it"
                                );
                                Some(AI_COMMANDS_UNCONFIRMED_STOP_MESSAGE)
                            }
                        };
                        if let Some(reason) = stop {
                            return (
                                StatusCode::OK,
                                Json(json!({
                                    "status": "ok",
                                    "stop": true,
                                    "reason": reason,
                                })),
                            )
                                .into_response();
                        }
                        return (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response();
                    }
                    Ok(false) => return json_error(StatusCode::NOT_FOUND, lost_message),
                    Err(err) => {
                        tracing::error!(
                            job_id = %job_id,
                            owner_id = %owner_id,
                            error = %err,
                            "failed to persist runner job heartbeat in PostgreSQL"
                        );
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Failed to renew job lease.",
                        );
                    }
                }
            }
            Ok(None) => {}
            Err(err) => {
                tracing::error!(
                    job_id = %job_id,
                    owner_id = %owner_id,
                    error = %err,
                    "failed to load runner job for heartbeat from PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to load job for heartbeat.",
                );
            }
        }
    }
    match state.engine.heartbeat_job(job_id, owner_id, now) {
        Ok(None) => (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response(),
        Ok(Some(reason)) => (
            StatusCode::OK,
            Json(json!({ "status": "ok", "stop": true, "reason": reason })),
        )
            .into_response(),
        Err(_) => json_error(StatusCode::NOT_FOUND, lost_message),
    }
}

/// Takes the caller's result for a job it holds. Node answers every result
/// `{ accepted }`: one for a job the caller does not hold is not taken. The text is stored as
/// Node's `RunnerJobService.submitResult` stores it: made storable, the secrets the job was handed
/// and the key the result came with hidden, and an AI job's credentials masked - with the rules
/// of the program a resource AI agent ran too, when `resource_agent_type` names the agent's type.
pub(super) async fn job_result_response(
    state: &RunbookServerState,
    job_id_str: &str,
    owner_id: Uuid,
    owner_key: &str,
    resource_agent_type: Option<&str>,
    body: &Value,
) -> Response {
    let job_id = match parse_job_id(job_id_str) {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    let mut result = parse_job_result_payload(body);
    let now = Utc::now();

    if let Some(ref store) = state.pg_store {
        match store.get_job(job_id).await {
            Ok(Some((job, assigned))) => {
                if state.engine.get_job(job_id).is_none() {
                    // The row's origin and payload still say how its text is stored, below.
                    state.engine.upsert_job(job.clone(), assigned);
                }
                let mut hidden: Vec<String> = state
                    .engine
                    .get_job(job_id)
                    .map(|j| j.resolved_secret_values)
                    .unwrap_or_default();
                // Re-resolve RunbookVariable & ExternalMcpServer secrets directly from PostgreSQL
                // so a replica that did not originate the claim still scrubs every secret
                // (`RunnerJobService.getSecretValuesGivenToJob`, `A4-T6-08`).
                match store.load_secret_values_for_job(&job).await {
                    Ok(reloaded) => hidden.extend(reloaded),
                    Err(err) => {
                        tracing::warn!(
                            job_id = %job_id,
                            error = %err,
                            "failed to reload secret values from PostgreSQL for job result redaction"
                        );
                    }
                }
                hidden.push(owner_key.to_string());
                result.output =
                    redact_secret_values(&result.output.replace('\0', "\u{FFFD}"), &hidden);
                result.error_message = result
                    .error_message
                    .as_deref()
                    .map(|m| redact_secret_values(&m.replace('\0', "\u{FFFD}"), &hidden));
                let resource_command = resource_agent_type
                    .and_then(|resource_type| ResourceCommand::of(resource_type, &job));
                state.redact_ai_job_result(&job, resource_command.as_ref(), &mut result);

                match store
                    .submit_job_result(job_id, owner_id, &result, now)
                    .await
                {
                    Ok(Some(parent_exec_id)) => {
                        let _ = state
                            .engine
                            .submit_job_result(job_id, owner_id, Some(owner_key), result, now)
                            .await;
                        if let Some(exec_id) = parent_exec_id {
                            if let Err(err) = state
                                .engine
                                .queue
                                .enqueue(QueuedRunbookJob {
                                    runbook_execution_id: exec_id,
                                    delay: Duration::ZERO,
                                    idempotency_key: Some(format!("runbook-wake-{job_id}")),
                                    enqueued_at: now,
                                })
                                .await
                            {
                                tracing::error!(
                                    job_id = %job_id,
                                    execution_id = %exec_id,
                                    error = %err,
                                    "failed to enqueue runbook wake job after job result"
                                );
                            }
                        }
                        return (StatusCode::OK, Json(json!({ "accepted": true }))).into_response();
                    }
                    Ok(None) => {
                        return (StatusCode::OK, Json(json!({ "accepted": false })))
                            .into_response();
                    }
                    Err(err) => {
                        tracing::error!(
                            job_id = %job_id,
                            owner_id = %owner_id,
                            error = %err,
                            "failed to persist runner job result in PostgreSQL"
                        );
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Failed to save job result.",
                        );
                    }
                }
            }
            Ok(None) => {}
            Err(err) => {
                tracing::error!(
                    job_id = %job_id,
                    owner_id = %owner_id,
                    error = %err,
                    "failed to load runner job for result submission from PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to load job for result submission.",
                );
            }
        }
    }

    if let Some(job) = state.engine.get_job(job_id) {
        // In Node's order: the secrets hidden first (the engine hides them again as it takes the
        // result), then an AI job's credentials masked.
        let hidden: Vec<String> = job
            .resolved_secret_values
            .iter()
            .cloned()
            .chain(std::iter::once(owner_key.to_string()))
            .collect();
        result.output = redact_secret_values(&result.output.replace('\0', "\u{FFFD}"), &hidden);
        result.error_message = result
            .error_message
            .as_deref()
            .map(|m| redact_secret_values(&m.replace('\0', "\u{FFFD}"), &hidden));
        let resource_command =
            resource_agent_type.and_then(|resource_type| ResourceCommand::of(resource_type, &job));
        state.redact_ai_job_result(&job, resource_command.as_ref(), &mut result);
    }
    let accepted = state
        .engine
        .submit_job_result(job_id, owner_id, Some(owner_key), result, now)
        .await
        .unwrap_or(false);
    (StatusCode::OK, Json(json!({ "accepted": accepted }))).into_response()
}

pub(super) async fn handle_runner_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    headers: HeaderMap,
    raw_body: Bytes,
    is_legacy: bool,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let now = Utc::now();

    // Node's RunnerIngress heartbeat: the release is `agentVersion` when it
    // is a non-empty string, and host information is kept only when it is
    // JSON's object kind (`typeof === "object"`, so an array too); otherwise
    // what was known stays.
    let version = body
        .get("agentVersion")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);
    let host_info = body
        .get("hostInfo")
        .filter(|v| v.is_object() || v.is_array())
        .cloned();
    let takes_code_fixes = body
        .get("takesCodeFixes")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    state.runners.write().entry(runner.id).and_modify(|rec| {
        rec.last_alive = Some(now);
        rec.connection_status = RunnerConnectionStatus::Connected;
        if let Some(ref v) = version {
            rec.version = Some(v.clone());
        }
        if let Some(ref hi) = host_info {
            rec.host_info = hi.clone();
        }
        rec.takes_code_fixes = takes_code_fixes;

        // Global runners may upload bounded diagnostic log lines.
        if rec.is_global_runner {
            if let Some(lines) = body.get("logLines").and_then(Value::as_array) {
                rec.diagnostic_log_lines = lines
                    .iter()
                    .filter_map(Value::as_str)
                    .take(MAX_GLOBAL_RUNNER_LOG_LINES)
                    .map(ToOwned::to_owned)
                    .collect();
            }
        }
    });

    if let Some(ref store) = state.pg_store {
        if let Err(err) = store
            .record_runner_heartbeat(
                runner.id,
                now,
                version.as_deref(),
                host_info.as_ref(),
                takes_code_fixes,
            )
            .await
        {
            tracing::warn!(
                runner_id = %runner.id,
                error = %err,
                "failed to persist runner heartbeat in PostgreSQL"
            );
        }
    }

    state
        .engine
        .record_runner_heartbeat(runner.id, now, RunnerConnectionStatus::Connected);

    // Answered from the Runner as it was authenticated, as Node's
    // getHeartbeatAnswer answers from the authenticated row: a heartbeat
    // changes neither its capabilities nor whether it is global.
    let (caps, is_global) = (runner.capabilities, runner.is_global_runner);
    // Node's getHeartbeatAnswer: a project's Runner is told its
    // capabilities only; a global Runner that it is one, the step types
    // global Runners run, that it never runs AI commands, and its log level
    // while one is raised.
    let answer = if is_global {
        let mut answer = json!({
            "status": "ok",
            "isGlobalRunner": true,
            "globalStepTypes": ["JavaScript"],
            "capabilities": RunnerCapabilitySet {
                can_run_ai_commands: false,
                ..caps
            },
        });
        if let Some(raise) = state.raised_log_level_for_runners(now).await {
            answer["raisedLogLevel"] = raise.answer();
        }
        answer
    } else {
        json!({ "status": "ok", "capabilities": caps })
    };
    (StatusCode::OK, Json(answer)).into_response()
}

/// Every step type a Runner runs (Node's `RUNNER_EXECUTED_STEP_TYPES`).
pub(super) const RUNNER_EXECUTED_STEP_TYPES: [RunbookStepType; 6] = [
    RunbookStepType::JavaScript,
    RunbookStepType::Bash,
    RunbookStepType::Ssh,
    RunbookStepType::Kubernetes,
    RunbookStepType::Kubectl,
    RunbookStepType::McpProxy,
];

/// `RUNNER_EXECUTED_STEP_TYPES` as a refused claim names them.
pub(super) const RUNNER_EXECUTED_STEP_TYPE_NAMES: &str =
    "JavaScript, Bash, SSH, Kubernetes, Kubectl, McpProxy";

/// The kinds of work and the step types a claim may be served.
pub(super) type ClaimFilters = (Vec<RunnerJobOrigin>, Vec<RunbookStepType>);

/// The kinds of work and the step types a claim may be served, as Node's
/// `RunnerIngressAPI.claimNextJob` / `claimGlobalJob` decide them, or
/// `None` when the Runner is to be served nothing.
///
/// The kinds of work come from the Runner's capabilities in OneUptime,
/// never from the claim: revoking one stops that work on the next claim.
/// The Runner may narrow its step types (`stepTypes`), and a claim naming
/// anything else is refused. The Kubernetes agent chart's in-cluster
/// Runner is served kubectl only, whatever it asks for: a shell in that pod
/// would bypass the kubectl tier policy. A global Runner is served the
/// steps global Runners run while it runs runbooks.
pub(super) fn claim_filters(
    runner: &RegisteredRunner,
    body: &Value,
) -> Result<Option<ClaimFilters>, Response> {
    let caps = runner.capabilities;
    let (origins, step_types) = if runner.is_global_runner {
        let requested = parse_requested_step_types(body.get("stepTypes"))?;
        if !caps.can_run_runbooks {
            return Ok(None);
        }
        let step_types = requested
            .unwrap_or_else(|| vec![RunbookStepType::JavaScript])
            .into_iter()
            .filter(|step_type| step_type.is_global_runner_allowed())
            .collect();
        (vec![RunnerJobOrigin::Runbook], step_types)
    } else {
        let mut origins = Vec::new();
        if caps.can_run_runbooks {
            origins.push(RunnerJobOrigin::Runbook);
        }
        if caps.can_run_ai_commands {
            origins.extend([
                RunnerJobOrigin::AiRemediation,
                RunnerJobOrigin::AiInvestigation,
            ]);
        }
        if origins.is_empty() {
            return Ok(None);
        }
        let mut step_types = parse_requested_step_types(body.get("stepTypes"))?
            .unwrap_or_else(|| RUNNER_EXECUTED_STEP_TYPES.to_vec());
        if runner.is_kubernetes_agent {
            step_types.retain(|step_type| *step_type == RunbookStepType::Kubectl);
        }
        (origins, step_types)
    };
    Ok((!step_types.is_empty()).then_some((origins, step_types)))
}

/// Node's `RunnerIngressAPI.parseRequestedStepTypes`: no list is no
/// narrowing; a list may name only runner step types, each once.
pub(super) fn parse_requested_step_types(
    raw: Option<&Value>,
) -> Result<Option<Vec<RunbookStepType>>, Response> {
    let items = match raw {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(items)) => items,
        Some(_) => {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "stepTypes must be an array of runner step types.",
            ))
        }
    };
    let mut step_types = Vec::new();
    for item in items {
        let step_type = item
            .as_str()
            .and_then(|_| serde_json::from_value::<RunbookStepType>(item.clone()).ok())
            .filter(|step_type| step_type.is_runner_side())
            .ok_or_else(|| {
                json_error(
                    StatusCode::BAD_REQUEST,
                    &format!(
                        "stepTypes may only name runner step types ({RUNNER_EXECUTED_STEP_TYPE_NAMES}); got {item}."
                    ),
                )
            })?;
        if !step_types.contains(&step_type) {
            step_types.push(step_type);
        }
    }
    Ok(Some(step_types))
}

/// Node's words for a kubectl script step claimed by a Runner that did not
/// say it runs one (`RunnerIngressAPI.KUBECTL_SCRIPT_NEEDS_NEWER_RUNNER`).
pub const KUBECTL_SCRIPT_NEEDS_NEWER_RUNNER: &str = "This kubectl step runs a script, and this Runner is too old to run one, so it was not run. Update the Runner to your server's version (pull its image again and restart it), then run the runbook again.";

/// Node's words for an SSH step that names the machine's host keys, claimed
/// by a Runner that did not say it checks them
/// (`RunnerIngressAPI.SSH_HOST_KEY_NEEDS_NEWER_RUNNER`).
pub const SSH_HOST_KEY_NEEDS_NEWER_RUNNER: &str = "This SSH step checks the machine's host key, and this Runner is too old to check one, so it was not run. Update the Runner to your server's version (pull its image again and restart it), then run the runbook again.";

/// Why a claimed step must not be handed to this Runner, as Node's
/// `RunnerIngress` decides it (`RunnerFeatures`). Only a runbook's own step
/// that takes variables - an SSH or kubectl script step with no runbook
/// credential (`jobUsesRunbookVariables`) - on a Runner that is not the
/// Kubernetes agent's is gated: a kubectl script step needs a Runner that
/// says "kubectl-script"; an SSH step whose Host key field names the
/// machine's keys (what its credential's `hostKeys` are made from) needs one
/// that says "ssh-host-key", since an older Runner would sign in without
/// checking them.
pub(super) fn needs_newer_runner(
    job: &RunnerJob,
    runner: &RegisteredRunner,
    features: &HashSet<String>,
) -> Option<&'static str> {
    let uses_runbook_credential =
        matches!(job.payload.get("credentialId"), Some(Value::String(id)) if !id.is_empty());
    if runner.is_kubernetes_agent
        || job.origin != RunnerJobOrigin::Runbook
        || uses_runbook_credential
    {
        return None;
    }
    match job.step_type {
        RunbookStepType::Kubernetes if !features.contains("kubectl-script") => {
            Some(KUBECTL_SCRIPT_NEEDS_NEWER_RUNNER)
        }
        RunbookStepType::Ssh
            if !features.contains("ssh-host-key")
                && !js_trim(&js_text_or_empty(job.payload.get("hostKey"))).is_empty() =>
        {
            Some(SSH_HOST_KEY_NEEDS_NEWER_RUNNER)
        }
        _ => None,
    }
}

/// Fails a job that was already claimed (e.g. kill-switch refusal, runner too old,
/// or forbidden credential payload), persisting to PostgreSQL when configured.
pub(super) async fn fail_claimed_job(
    state: &RunbookServerState,
    job: &RunnerJob,
    owner_id: Uuid,
    owner_key: &str,
    message: String,
    now: DateTime<Utc>,
) {
    let mut result = RunnerJobResult {
        success: false,
        output: String::new(),
        structured_output: None,
        exit_code: None,
        error_message: Some(message),
    };
    // Stored as every AI job's text is, though the server wrote it (Node's submitResult).
    state.redact_ai_job_result(job, None, &mut result);
    if let Some(ref store) = state.pg_store {
        match store
            .submit_job_result(job.job_id, owner_id, &result, now)
            .await
        {
            Ok(Some(Some(exec_id))) => {
                if let Err(err) = state
                    .engine
                    .queue
                    .enqueue(QueuedRunbookJob {
                        runbook_execution_id: exec_id,
                        delay: Duration::ZERO,
                        idempotency_key: Some(format!("runbook-wake-{}", job.job_id)),
                        enqueued_at: now,
                    })
                    .await
                {
                    tracing::error!(
                        job_id = %job.job_id,
                        execution_id = %exec_id,
                        error = %err,
                        "failed to enqueue runbook wake job after failing claimed job"
                    );
                }
            }
            Ok(_) => {}
            Err(err) => {
                tracing::error!(
                    job_id = %job.job_id,
                    owner_id = %owner_id,
                    error = %err,
                    "failed to persist failure result for claimed runner job"
                );
            }
        }
    }
    let _ = state
        .engine
        .submit_job_result(job.job_id, owner_id, Some(owner_key), result, now)
        .await;
}

/// Loads `"RunbookSecret"` values from PostgreSQL into `engine` before resolving secrets
/// for a `Runbook`-origin job on a non-Kubernetes-agent Runner.
pub(super) async fn hydrate_job_secrets_from_pg(
    state: &RunbookServerState,
    job: &RunnerJob,
    is_global_runner: bool,
    is_kubernetes_agent: bool,
) -> ResolvedJobSecrets {
    if !job.origin.is_ai_origin() && !is_kubernetes_agent && !job.secret_variable_names.is_empty() {
        if let Some(ref store) = state.pg_store {
            if let Ok(secrets) = store
                .load_project_secrets(job.project_id, &job.secret_variable_names, is_global_runner)
                .await
            {
                for (name, val) in secrets {
                    state.engine.set_project_secret(job.project_id, name, val);
                }
            }
        }
    }
    state
        .engine
        .resolve_secrets_for_claim(job, is_kubernetes_agent)
}

/// Reads `waitSeconds` from a `claim-next-job` request body, floored and clamped to
/// `0..=MAX_AGENT_CLAIM_WAIT_SECONDS` (`AgentClaimLongPoll.readWaitSeconds`).
pub(super) fn read_claim_wait_seconds(body: &Value) -> u64 {
    let Some(raw) = body.get("waitSeconds").and_then(Value::as_f64) else {
        return 0;
    };
    if !raw.is_finite() || raw <= 0.0 {
        return 0;
    }
    (raw.floor() as u64).min(MAX_AGENT_CLAIM_WAIT_SECONDS)
}

/// Builds the empty `claim-next-job` response (`{ "job": null }`, adding `"pollAfterSeconds": 0`
/// after a `waitSeconds` long-poll timeout per `AgentClaimLongPoll.toResponseBody`).
pub(super) fn empty_claim_response(waited: bool) -> Response {
    if waited {
        (
            StatusCode::OK,
            Json(json!({ "job": null, "pollAfterSeconds": 0 })),
        )
            .into_response()
    } else {
        (StatusCode::OK, Json(json!({ "job": null }))).into_response()
    }
}

/// Returns `true` when an online agent has been silent for at least
/// `AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS` (40s), allowing a restarted instance to take over
/// seamlessly without `previousAgentKey`.
pub(super) fn is_silent_takeover_allowed(
    last_alive: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    match last_alive {
        None => true,
        Some(ts) => {
            now.signed_duration_since(ts)
                >= ChronoDuration::seconds(AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS as i64)
        }
    }
}

struct PreparedClaimPayload {
    script: String,
    payload: Value,
    credential: Option<Value>,
    secret_values: Vec<String>,
}

async fn poll_next_runner_job(
    state: &Arc<RunbookServerState>,
    runner: &RegisteredRunner,
    allowed_origins: &[RunnerJobOrigin],
    allowed_step_types: &[RunbookStepType],
    cluster_identifier: Option<&str>,
    wait_seconds: u64,
) -> Result<Option<(RunnerJob, ResolvedJobSecrets)>, Response> {
    let waited = wait_seconds > 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_seconds);
    loop {
        let now = Utc::now();
        let attempt: Option<(RunnerJob, ResolvedJobSecrets)> =
            if let Some(ref store) = state.pg_store {
                let mut selected = None;
                for _ in 0..8 {
                    match store
                        .claim_next_runner_job(
                            runner.id,
                            runner.project_id,
                            runner.is_global_runner,
                            allowed_origins,
                            allowed_step_types,
                            cluster_identifier,
                            now,
                        )
                        .await
                    {
                        Ok(Some(mut job)) => {
                            let refusal = state.ai_command_claim_refusal(&job, runner.id).await?;
                            if let Some(refusal) = refusal {
                                state.engine.upsert_job(job.clone(), Some(runner.id));
                                fail_claimed_job(
                                    state,
                                    &job,
                                    runner.id,
                                    &runner.key,
                                    refusal.to_string(),
                                    now,
                                )
                                .await;
                                continue;
                            }
                            let resolved = hydrate_job_secrets_from_pg(
                                state,
                                &job,
                                runner.is_global_runner,
                                runner.is_kubernetes_agent,
                            )
                            .await;
                            job.resolved_secret_values = resolved.secret_values.clone();
                            state.engine.upsert_job(job.clone(), Some(runner.id));
                            selected = Some((job, resolved));
                            break;
                        }
                        Ok(None) => break,
                        Err(err) => {
                            tracing::error!(
                                runner_id = %runner.id,
                                error = %err,
                                "failed to claim next runner job from PostgreSQL"
                            );
                            return Err(json_error(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "Failed to claim next runner job.",
                            ));
                        }
                    }
                }
                selected
            } else {
                state.engine.claim_next_runner_job(
                    runner.id,
                    runner.is_global_runner,
                    runner.is_kubernetes_agent,
                    allowed_origins,
                    allowed_step_types,
                    cluster_identifier,
                    now,
                )
            };

        if attempt.is_some() {
            return Ok(attempt);
        }
        let now_instant = tokio::time::Instant::now();
        if !waited || now_instant >= deadline {
            return Ok(None);
        }
        let sleep_for = (deadline - now_instant).min(CLAIM_LONG_POLL_SLICE);
        tokio::time::sleep(sleep_for).await;
    }
}

/// Resolves `RunbookVariable` references and SSH/kubeconfig credentials at claim time (#14102).
/// Never runs for AI-composed commands or in-cluster kubernetes-agent Runners.
async fn prepare_claimed_job_variables(
    state: &Arc<RunbookServerState>,
    runner: &RegisteredRunner,
    job: &RunnerJob,
    prepared: &mut PreparedClaimPayload,
) -> Result<(), Response> {
    if runner.is_kubernetes_agent
        || job.origin.is_ai_origin()
        || !job_uses_runbook_variables(job.step_type, &job.payload)
    {
        return Ok(());
    }
    let references = get_runbook_job_variable_references(job);
    let needs_variable_prep = !references.is_empty()
        || matches!(
            job.step_type,
            RunbookStepType::Ssh | RunbookStepType::Kubernetes
        );
    if !needs_variable_prep {
        return Ok(());
    }
    let names_local = references
        .iter()
        .any(|r| r.scope == RunbookVariableScope::Local);
    let runbook_id = if names_local {
        if let Some(exec_id) = job.runbook_execution_id {
            let from_pg = if let Some(ref store) = state.pg_store {
                store
                    .get_execution_runbook_id(exec_id, job.project_id)
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            from_pg.or_else(|| {
                state
                    .engine
                    .get_execution_runbook_id(exec_id, job.project_id)
            })
        } else {
            None
        }
    } else {
        None
    };

    let mut records = if let Some(ref store) = state.pg_store {
        store
            .load_runbook_variables(job.project_id, runbook_id, &references)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let existing_ids: HashSet<Uuid> = records.iter().map(|r| r.id).collect();
    for mem_rec in state
        .engine
        .get_runbook_variables_for_project(job.project_id)
    {
        if !existing_ids.contains(&mem_rec.id) {
            records.push(mem_rec);
        }
    }

    let access = if runner.is_global_runner {
        RunbookVariableAccess::GlobalRunner
    } else {
        RunbookVariableAccess::ProjectRunner {
            runner_id: runner.id,
        }
    };

    let mut job_for_prep = job.clone();
    job_for_prep.script = prepared.script.clone();
    job_for_prep.payload = prepared.payload.clone();

    match prepare_job_variables(&job_for_prep, job.project_id, runbook_id, access, &records) {
        PreparedJobVariables::Refused { refusal } => {
            fail_claimed_job(state, job, runner.id, &runner.key, refusal, Utc::now()).await;
            Err((StatusCode::OK, Json(json!({ "job": null }))).into_response())
        }
        PreparedJobVariables::Ready {
            script,
            payload,
            credential,
            secret_values: var_secrets,
        } => {
            prepared.script = script;
            prepared.payload = payload;
            prepared.credential = credential;
            for secret in var_secrets {
                if !secret.is_empty() && !prepared.secret_values.contains(&secret) {
                    prepared.secret_values.push(secret);
                }
            }
            state
                .engine
                .set_job_resolved_secrets(job.job_id, prepared.secret_values.clone());
            Ok(())
        }
    }
}

/// Injects `ExternalMcpServer` credentials for `McpProxy` (Project Runners only).
async fn prepare_claimed_mcp_proxy(
    state: &Arc<RunbookServerState>,
    runner: &RegisteredRunner,
    features: &HashSet<String>,
    job: &RunnerJob,
    prepared: &mut PreparedClaimPayload,
) -> Result<(), Response> {
    if job.step_type != RunbookStepType::McpProxy {
        return Ok(());
    }
    let refusal = if runner.is_kubernetes_agent {
        Some("An in-cluster Kubernetes agent Runner cannot execute MCP proxy jobs.")
    } else if runner.is_global_runner {
        Some("Global Runners cannot proxy private-network or stdio MCP servers. Select one of your project's own Runners.")
    } else if !features.contains("mcp-proxy") {
        Some(MCP_PROXY_NEEDS_NEWER_RUNNER)
    } else {
        None
    };
    if let Some(refusal) = refusal {
        fail_claimed_job(
            state,
            job,
            runner.id,
            &runner.key,
            refusal.to_string(),
            Utc::now(),
        )
        .await;
        return Err((StatusCode::OK, Json(json!({ "job": null }))).into_response());
    }
    // Node's `prepareMcpProxyClaim`: held to Enable AI except Test connection, the server
    // must be this project's and turned on, and only a private HTTP call signs in.
    match prepare_mcp_proxy_claim(state, job).await {
        Ok(Some(cfg)) => {
            if let Some(credential) = cfg.mcp_proxy_credential() {
                prepared.secret_values.extend(
                    cfg.secret_values
                        .iter()
                        .filter(|value| !value.is_empty())
                        .cloned(),
                );
                state
                    .engine
                    .set_job_resolved_secrets(job.job_id, prepared.secret_values.clone());
                prepared.credential = Some(credential);
            }
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(refusal) => {
            fail_claimed_job(state, job, runner.id, &runner.key, refusal, Utc::now()).await;
            Err((StatusCode::OK, Json(json!({ "job": null }))).into_response())
        }
    }
}

pub(super) async fn handle_runner_claim_next_job(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    headers: HeaderMap,
    raw_body: Bytes,
    is_legacy: bool,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };

    let (allowed_origins, allowed_step_types) = match claim_filters(&runner, &body) {
        Ok(Some(filters)) => filters,
        Ok(None) => return empty_claim_response(false),
        Err(refusal) => return refusal,
    };

    let features: HashSet<String> = body
        .get("features")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let cluster_identifier = body
        .get("clusterIdentifier")
        .and_then(Value::as_str)
        .or(runner.cluster_identifier.as_deref());

    let wait_seconds = read_claim_wait_seconds(&body);
    let waited = wait_seconds > 0;
    let claimed = match poll_next_runner_job(
        &state,
        &runner,
        &allowed_origins,
        &allowed_step_types,
        cluster_identifier,
        wait_seconds,
    )
    .await
    {
        Ok(claimed) => claimed,
        Err(resp) => return resp,
    };

    let Some((job, resolved)) = claimed else {
        return empty_claim_response(waited);
    };

    // Node's `RunnerIngressAPI.claimNextJob`: a job that still names a removed runbook
    // credential (`payload.credentialId`) is failed with what to do, never run.
    if job
        .payload
        .get("credentialId")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty())
    {
        let refusal = if job.origin.is_ai_origin() {
            REMOVED_CREDENTIAL_COMMAND_REFUSAL
        } else {
            REMOVED_CREDENTIAL_STEP_REFUSAL
        };
        fail_claimed_job(
            &state,
            &job,
            runner.id,
            &runner.key,
            refusal.to_string(),
            Utc::now(),
        )
        .await;
        return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
    }

    if let Some(refusal) = needs_newer_runner(&job, &runner, &features) {
        fail_claimed_job(
            &state,
            &job,
            runner.id,
            &runner.key,
            refusal.to_string(),
            Utc::now(),
        )
        .await;
        return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
    }

    let mut prepared = PreparedClaimPayload {
        script: resolved.script,
        payload: resolved.payload,
        credential: None,
        secret_values: resolved.secret_values,
    };
    if let Err(resp) = prepare_claimed_job_variables(&state, &runner, &job, &mut prepared).await {
        return resp;
    }
    if let Err(resp) =
        prepare_claimed_mcp_proxy(&state, &runner, &features, &job, &mut prepared).await
    {
        return resp;
    }

    (
        StatusCode::OK,
        Json(json!({
            "job": {
                "jobId": job.job_id,
                "runbookExecutionId": job.runbook_execution_id,
                "origin": job.origin,
                "stepId": job.step_id,
                "stepType": job.step_type,
                "script": prepared.script,
                "payload": prepared.payload,
                "credential": prepared.credential,
                "inputs": job.inputs,
                "trigger": job.trigger,
                "timeoutInMs": job.timeout_in_ms,
                "leaseExpiresAt": job.lease_expires_at,
                "secretValues": prepared.secret_values,
            }
        })),
    )
        .into_response()
}

pub(super) async fn handle_runner_job_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
    is_legacy: bool,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    job_heartbeat_response(&state, &job_id_str, runner.id, RUNNER_JOB_LOST_MESSAGE).await
}

pub(super) async fn handle_runner_job_result(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
    is_legacy: bool,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    job_result_response(&state, &job_id_str, runner.id, &runner.key, None, &body).await
}

pub(super) async fn handle_runner_disconnect(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    headers: HeaderMap,
    raw_body: Bytes,
    is_legacy: bool,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let now = Utc::now();
    state.runners.write().entry(runner.id).and_modify(|rec| {
        rec.connection_status = RunnerConnectionStatus::Disconnected;
    });
    if let Some(ref store) = state.pg_store {
        if let Err(err) = store.mark_runner_disconnected(runner.id, now).await {
            tracing::warn!(
                runner_id = %runner.id,
                error = %err,
                "failed to persist runner disconnect in PostgreSQL"
            );
        }
    }
    state
        .engine
        .record_runner_heartbeat(runner.id, now, RunnerConnectionStatus::Disconnected);
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

pub(super) async fn handle_register_kubernetes_agent(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let project_id = match state.resolve_telemetry_ingest_project(&headers).await {
        Ok(project_id) => project_id,
        Err(refusal) => return refusal,
    };
    let Some(cluster_name) = body
        .get("clusterName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(StatusCode::BAD_REQUEST, "clusterName is required.");
    };
    let prev_key = body
        .get("previousRunnerKey")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty());
    let version = body
        .get("agentVersion")
        .and_then(Value::as_str)
        .filter(|version| !version.is_empty())
        .map(ToOwned::to_owned);

    // Check if superseded by a live Kubernetes AI Agent for the same cluster.
    let mut superseded = state.k8s_ai_agents.read().values().any(|a| {
        a.project_id == project_id
            && a.cluster_identifier == cluster_name
            && a.connection_status == RunnerConnectionStatus::Connected
    });
    if !superseded {
        if let Some(ref store) = state.pg_store {
            match store
                .find_kubernetes_ai_agent_by_cluster(project_id, cluster_name)
                .await
            {
                Ok(Some(pg_agent)) => {
                    superseded = pg_agent.connection_status == RunnerConnectionStatus::Connected;
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::error!(
                        project_id = %project_id,
                        cluster = %cluster_name,
                        error = %err,
                        "failed to check Kubernetes AI agent supersession in PostgreSQL"
                    );
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to verify cluster agent registration state.",
                    );
                }
            }
        }
    }
    if superseded {
        return json_error_with_retry_after(
            StatusCode::FORBIDDEN,
            json!({
                "message": "This cluster is managed by an online Kubernetes AI agent.",
                "reason": "superseded_by_ai_agent",
                "retryAfterSeconds": REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
            }),
            REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
        );
    }

    // Check for an existing live kubernetes-agent Runner for this cluster (PostgreSQL-first).
    let now = Utc::now();
    let mut existing = if let Some(ref store) = state.pg_store {
        match store
            .find_kubernetes_agent_runner(project_id, cluster_name)
            .await
        {
            Ok(found) => found,
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    cluster = %cluster_name,
                    error = %err,
                    "failed to query existing kubernetes-agent Runner in PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to load kubernetes-agent Runner registration.",
                );
            }
        }
    } else {
        None
    };
    if existing.is_none() {
        existing = state
            .runners
            .read()
            .values()
            .find(|r| {
                r.project_id == Some(project_id)
                    && r.is_kubernetes_agent
                    && r.cluster_identifier.as_deref() == Some(cluster_name)
            })
            .cloned();
    }

    if let Some(mut ex) = existing {
        let continuity_ok = prev_key.is_some_and(|pk| timing_safe_equal(pk, &ex.key));
        let silent_takeover = is_silent_takeover_allowed(ex.last_alive, now);
        if ex.connection_status == RunnerConnectionStatus::Connected
            && !continuity_ok
            && !silent_takeover
        {
            return json_error_with_retry_after(
                StatusCode::FORBIDDEN,
                json!({
                    "message": "A previous kubernetes-agent Runner instance for this cluster is still online.",
                    "reason": "previous_instance_online",
                    "retryAfterSeconds": REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
                }),
                REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
            );
        }
        let new_key = generate_webhook_secret_key();
        ex.key = new_key.clone();
        if version.is_some() {
            ex.version = version;
        }
        ex.connection_status = RunnerConnectionStatus::Connected;
        ex.last_alive = Some(now);
        if let Some(ref store) = state.pg_store {
            if let Err(err) = store.upsert_runner(&ex).await {
                tracing::error!(
                    runner_id = %ex.id,
                    project_id = %project_id,
                    cluster = %cluster_name,
                    error = %err,
                    "failed to persist rotated kubernetes-agent Runner key in PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save kubernetes-agent Runner registration.",
                );
            }
        }
        state.upsert_runner(ex.clone());
        return kubernetes_agent_runner_identity(ex.id, &new_key, cluster_name, "already_bound");
    }

    // It gives OneUptime AI kubectl access to its cluster, and never runs
    // runbooks or code fixes (Node's KubernetesClusterAiAccessService).
    let runner_id = Uuid::new_v4();
    let runner_key = generate_webhook_secret_key();
    let created = RegisteredRunner {
        id: runner_id,
        project_id: Some(project_id),
        key: runner_key.clone(),
        is_global_runner: false,
        is_kubernetes_agent: true,
        cluster_identifier: Some(cluster_name.to_string()),
        capabilities: RunnerCapabilitySet {
            can_run_runbooks: false,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: true,
        },
        version,
        host_info: Value::Object(Map::new()),
        takes_code_fixes: false,
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(now),
        diagnostic_log_lines: Vec::new(),
    };
    if let Some(ref store) = state.pg_store {
        if let Err(err) = store.upsert_runner(&created).await {
            tracing::error!(
                runner_id = %runner_id,
                project_id = %project_id,
                cluster = %cluster_name,
                error = %err,
                "failed to persist new kubernetes-agent Runner in PostgreSQL"
            );
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to save kubernetes-agent Runner registration.",
            );
        }
    }
    state.upsert_runner(created);
    state
        .engine
        .record_runner_heartbeat(runner_id, now, RunnerConnectionStatus::Connected);
    kubernetes_agent_runner_identity(runner_id, &runner_key, cluster_name, "first_bind")
}

/// What Node's `registerKubernetesAgentRunner` answers: the Runner's
/// identity, its cluster's binding, and the capabilities it is told. The
/// port keeps no cluster rows, so the cluster is known by its name and the
/// in-cluster Runner is bound to it by that name: on its first registration
/// (`first_bind`) and on every re-key after (`already_bound`).
pub(super) fn kubernetes_agent_runner_identity(
    runner_id: Uuid,
    runner_key: &str,
    cluster_name: &str,
    binding_state: &str,
) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "runnerId": runner_id,
            "runnerKey": runner_key,
            "clusterId": cluster_name,
            "isBoundToCluster": true,
            "bindingState": binding_state,
            "capabilities": {
                "canRunRunbooks": false,
                "canRunCodeFixTasks": false,
                "canRunAiCommands": true,
            },
        })),
    )
        .into_response()
}
