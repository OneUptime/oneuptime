//! Kubernetes AI Agent (`/kubernetes-ai-agent-ingest/*`) and Resource AI Agent (`/resource-ai-agent-ingest/*`) ingress handlers.

use super::*;
use crate::agent_posture::{stored_cluster_posture, stored_posture};
use crate::engine::RunnerConnectionStatus;
use crate::governance::{generate_webhook_secret_key, RunnerJobResult};
use crate::pg_store::{
    deterministic_cluster_uuid, deterministic_resource_uuid, sha256_hex, AiAgentTable,
    PgRunbookStore, PgRunbookStoreError, DATABASE_SERVER_RESOURCE_TYPE,
};
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_model_hooks::resource_ai_access;
use ou_model_hooks::resource_ai_access::settings::Place;
use ou_resource_policy::types::AiResourceType;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

// ============================================================================
// Kubernetes AI Agent Ingress (`/kubernetes-ai-agent-ingest/*`)
// ============================================================================

pub(super) const K8S_AI_AGENT_INVALID_KEY_MESSAGE: &str = "This Kubernetes AI agent's id or key is not valid (the agent may have been reset or registered again). Register again.";
pub(super) const RESOURCE_AI_AGENT_INVALID_KEY_MESSAGE: &str = "This resource AI agent's id or key is not valid (the agent may have been reset or registered again). Register again.";

pub(super) async fn authenticate_k8s_ai_agent(
    state: &RunbookServerState,
    headers: &HeaderMap,
    body: &Value,
) -> Result<(RegisteredKubernetesAiAgent, String), Response> {
    let (id, key) = parse_ai_agent_credentials(headers, body, K8S_AI_AGENT_INVALID_KEY_MESSAGE)?;
    let agent = state
        .load_k8s_ai_agent(id)
        .await
        .map_err(|error| storage_failed(&error, "Failed to read the AI agent."))?
        .filter(|a| PgRunbookStore::verify_agent_key(&key, &a.key))
        .ok_or_else(|| json_error(StatusCode::UNAUTHORIZED, K8S_AI_AGENT_INVALID_KEY_MESSAGE))?;
    Ok((agent, key))
}

/// A registration refused for a reason the agent must fix (Node's
/// `ResourceAiAgentRegistrationRefusedException`): a 403 with the reason, and no time to try again.
pub(super) fn registration_refused(reason: &str, message: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({ "message": message, "reason": reason })),
    )
        .into_response()
}

/// Longest cluster name a Kubernetes AI agent may register with (Node's
/// `MAX_KUBERNETES_AI_AGENT_CLUSTER_NAME_LENGTH`, `ColumnLength.ShortText`).
pub(super) const MAX_K8S_AI_AGENT_CLUSTER_NAME_LENGTH: usize = 100;

/// Node's `KubernetesAiAgentService.getValidClusterName`: the trimmed name,
/// or a 403 `cluster_name_invalid` refusal saying what to set on the chart.
/// Nothing about it clears on its own, so it names no time to try again.
pub(super) fn valid_k8s_ai_agent_cluster_name(body: &Value) -> Result<&str, Response> {
    let refusal = |message: String| {
        (
            StatusCode::FORBIDDEN,
            Json(json!({ "message": message, "reason": "cluster_name_invalid" })),
        )
            .into_response()
    };
    let cluster_name = body
        .get("clusterName")
        .and_then(Value::as_str)
        .map_or("", str::trim);
    if cluster_name.is_empty() {
        return Err(refusal(
            "The Kubernetes AI agent did not send a cluster name. Set clusterName on the kubernetes-agent chart.".to_string(),
        ));
    }
    // A JavaScript string's length: UTF-16 code units.
    let length = cluster_name.encode_utf16().count();
    if length > MAX_K8S_AI_AGENT_CLUSTER_NAME_LENGTH {
        return Err(refusal(format!(
            "The cluster name is {length} characters long; the limit is {MAX_K8S_AI_AGENT_CLUSTER_NAME_LENGTH}. Set a shorter clusterName on the kubernetes-agent chart."
        )));
    }
    Ok(cluster_name)
}

/// Whether a Runner is online now (`KubernetesClusterAiAccessService.isRunnerOnline`): it
/// heartbeated within the alive window and has not signed off since.
pub(crate) fn is_runner_online(
    last_alive: Option<DateTime<Utc>>,
    status: RunnerConnectionStatus,
    now: DateTime<Utc>,
) -> bool {
    let heard_lately = last_alive.is_some_and(|at| {
        now.signed_duration_since(at) < ChronoDuration::seconds(RUNNER_ALIVE_WINDOW_SECONDS)
    });
    heard_lately && status != RunnerConnectionStatus::Disconnected
}

/// Whether a Kubernetes AI agent is online now (`KubernetesAiAgentService.isOnline`), which is
/// said to be for as long as a Runner.
pub(crate) fn is_ai_agent_online(
    last_alive: Option<DateTime<Utc>>,
    status: RunnerConnectionStatus,
    now: DateTime<Utc>,
) -> bool {
    let heard_lately = last_alive.is_some_and(|at| {
        now.signed_duration_since(at) <= ChronoDuration::seconds(RUNNER_ALIVE_WINDOW_SECONDS)
    });
    heard_lately && status == RunnerConnectionStatus::Connected
}

/// Refuses a Kubernetes AI agent's registration while its cluster's previous in-cluster Runner -
/// the kubernetes-agent chart's ai-runner, which this agent replaces - is online
/// (`KubernetesAiAgentService.assertLegacyRunnerIsNotOnline`): during a helm upgrade the old pod
/// stops within seconds of the new one starting, so the agent is only asked to wait, and an
/// ingestion key alone never takes a cluster away from a Runner that is still working. A lookup
/// that fails refuses too: the agent retries.
pub(super) async fn assert_legacy_runner_is_not_online(
    store: &PgRunbookStore,
    project_id: Uuid,
    cluster_name: &str,
) -> Result<(), Response> {
    let runner = store
        .find_kubernetes_agent_runner(project_id, cluster_name)
        .await
        .map_err(|err| {
            tracing::error!(
                project_id = %project_id,
                cluster = %cluster_name,
                error = %err,
                "failed to look up the previous in-cluster Runner of a Kubernetes AI agent's cluster"
            );
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load Kubernetes AI agent registration.",
            )
        })?;
    let Some(runner) = runner else {
        return Ok(());
    };
    if !is_runner_online(runner.last_alive, runner.connection_status, Utc::now()) {
        return Ok(());
    }
    tracing::info!(
        project_id = %project_id,
        cluster = %cluster_name,
        runner_id = %runner.id,
        "asked a Kubernetes AI agent to wait: its cluster's previous in-cluster Runner is still online"
    );
    Err(json_error_with_retry_after(
        StatusCode::FORBIDDEN,
        json!({
            "message": format!(
                "The previous in-cluster Runner of cluster \"{cluster_name}\" is still online. This is normal for a few seconds during a helm upgrade, and the agent retries on its own. If it lasts, remove the old ai-runner pod."
            ),
            "reason": "legacy_runner_online",
            "retryAfterSeconds": LEGACY_RUNNER_ONLINE_RETRY_AFTER_SECS,
        }),
        LEGACY_RUNNER_ONLINE_RETRY_AFTER_SECS,
    ))
}

/// Refuses a new agent row of `table` once the project holds [`MAX_AI_AGENTS_PER_PROJECT`] of
/// them, or [`MAX_NEW_AI_AGENTS_PER_PROJECT_PER_HOUR`] were made in the last hour
/// (`assertAgentMayBeCreated`): a 403 that says which, `agent_cap_reached`. At its cap, a
/// project's resource AI agents not heard from in [`RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS`] make
/// room first; removing them is best-effort.
pub(super) async fn assert_agent_may_be_created(
    store: &PgRunbookStore,
    table: AiAgentTable,
    project_id: Uuid,
    named: &str,
) -> Result<(), Response> {
    let failed = |err: PgRunbookStoreError| {
        tracing::error!(
            project_id = %project_id,
            agent = %named,
            error = %err,
            "failed to count a project's AI agents before registering a new one"
        );
        json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to save AI agent registration.",
        )
    };
    let hour_ago = Utc::now() - ChronoDuration::hours(1);
    let (mut total, mut last_hour) = store
        .count_ai_agents(table, project_id, hour_ago)
        .await
        .map_err(failed)?;
    if table == AiAgentTable::Resource && total >= MAX_AI_AGENTS_PER_PROJECT {
        let silent_since = Utc::now() - ChronoDuration::days(RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS);
        match store
            .reclaim_resource_ai_agents_silent_since(project_id, silent_since)
            .await
        {
            Ok(0) => {}
            Ok(removed) => {
                tracing::info!(
                    project_id = %project_id,
                    removed,
                    "removed resource AI agents not heard from in {RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS} days, to make room for a new one"
                );
                (total, last_hour) = store
                    .count_ai_agents(table, project_id, hour_ago)
                    .await
                    .map_err(failed)?;
            }
            Err(err) => tracing::error!(
                project_id = %project_id,
                error = %err,
                "could not remove the long-offline resource AI agents of a project"
            ),
        }
    }
    let (kind, room) = match table {
        AiAgentTable::Kubernetes => (
            "Kubernetes AI agents",
            "Delete the clusters you no longer use under Kubernetes; the agent then connects on its next retry.".to_string(),
        ),
        AiAgentTable::Resource => (
            "resource AI agents",
            format!("An agent not heard from in {RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS} days makes room for a new one; to make room now, delete the resources you no longer use in OneUptime. The agent connects on its next retry."),
        ),
    };
    let refused = |message: String| {
        tracing::warn!(project_id = %project_id, agent = %named, "refused to create an AI agent: {message}");
        (
            StatusCode::FORBIDDEN,
            Json(json!({ "message": message, "reason": "agent_cap_reached" })),
        )
            .into_response()
    };
    if total >= MAX_AI_AGENTS_PER_PROJECT {
        return Err(refused(format!(
            "This project already has {total} {kind}, which is its limit ({MAX_AI_AGENTS_PER_PROJECT}). {room}"
        )));
    }
    if last_hour >= MAX_NEW_AI_AGENTS_PER_PROJECT_PER_HOUR {
        return Err(refused(format!(
            "{last_hour} {kind} connected to this project in the last hour, which is its limit ({MAX_NEW_AI_AGENTS_PER_PROJECT_PER_HOUR}). The agent connects on a later retry."
        )));
    }
    Ok(())
}

pub(super) async fn handle_k8s_ai_register(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (project_id, _cloud_auth) = match state
        .resolve_registration_auth(&headers, RegistrationSurface::KubernetesAiAgent)
        .await
    {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };
    let cluster_name = match valid_k8s_ai_agent_cluster_name(&body) {
        Ok(cluster_name) => cluster_name,
        Err(refusal) => return refusal,
    };
    let prev_key = body
        .get("previousAgentKey")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty());
    let version = body
        .get("agentVersion")
        .and_then(Value::as_str)
        .filter(|version| !version.is_empty())
        .map(ToOwned::to_owned);
    let now = Utc::now();

    if let Some(ref store) = state.pg_store {
        if let Err(refusal) =
            assert_legacy_runner_is_not_online(store, project_id, cluster_name).await
        {
            return refusal;
        }
    }

    // PostgreSQL-first read so restarts/other replicas always observe authoritative liveness (#14471).
    let existing = if let Some(ref store) = state.pg_store {
        match store
            .find_kubernetes_ai_agent_by_cluster(project_id, cluster_name)
            .await
        {
            Ok(found) => found,
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    cluster = %cluster_name,
                    error = %err,
                    "failed to query existing Kubernetes AI agent in PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to load Kubernetes AI agent registration.",
                );
            }
        }
    } else {
        state
            .k8s_ai_agents
            .read()
            .values()
            .find(|a| a.project_id == project_id && a.cluster_identifier == cluster_name)
            .cloned()
    };

    // Node's KubernetesAiAgentService.register: the cluster's agent is
    // re-keyed in place, so the key it held stops letting anyone in; while
    // it is online only a registration presenting that key is admitted,
    // unless the previous instance has been silent for >= 40 seconds.
    if let Some(mut ex) = existing {
        let continuity = prev_key.is_some_and(|pk| PgRunbookStore::verify_agent_key(pk, &ex.key));
        let silent_takeover = is_silent_takeover_allowed(ex.last_alive, now);
        if ex.connection_status == RunnerConnectionStatus::Connected
            && !continuity
            && !silent_takeover
        {
            return json_error_with_retry_after(
                StatusCode::FORBIDDEN,
                json!({
                    "message": format!(
                        "Another Kubernetes AI agent for cluster \"{cluster_name}\" is online. If it is the pod this one replaces, this agent takes its place as soon as it signs off, or once it has sent nothing for {AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS} seconds (a pod that was deleted with --force, OOM-killed or lost with its node); the agent retries on its own. If it lasts, make sure only one kubernetes-agent release uses clusterName \"{cluster_name}\"."
                    ),
                    "reason": "previous_instance_online",
                    "retryAfterSeconds": REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
                }),
                REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
            );
        }
        let agent_key = generate_webhook_secret_key();
        ex.key = sha256_hex(&agent_key);
        ex.connection_status = RunnerConnectionStatus::Connected;
        ex.last_alive = Some(now);
        if version.is_some() {
            ex.version = version;
        }
        let cluster_id = if let Some(ref store) = state.pg_store {
            match store.upsert_kubernetes_ai_agent(&ex, &agent_key).await {
                Ok(cid) => cid,
                Err(err) => {
                    tracing::error!(
                        agent_id = %ex.id,
                        project_id = %project_id,
                        cluster = %cluster_name,
                        error = %err,
                        "failed to persist rotated Kubernetes AI agent key in PostgreSQL"
                    );
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to save Kubernetes AI agent registration.",
                    );
                }
            }
        } else {
            deterministic_cluster_uuid(project_id, cluster_name)
        };
        state.upsert_kubernetes_ai_agent(ex.clone());
        take_cluster_agent_report(&state, ex.id, body.get("posture"), false).await;
        return k8s_ai_agent_identity(ex.id, &agent_key, cluster_id);
    }

    if let Some(ref store) = state.pg_store {
        let named = format!("cluster \"{cluster_name}\"");
        if let Err(refusal) =
            assert_agent_may_be_created(store, AiAgentTable::Kubernetes, project_id, &named).await
        {
            return refusal;
        }
    }
    let agent_id = Uuid::new_v4();
    let agent_key = generate_webhook_secret_key();
    let created = RegisteredKubernetesAiAgent {
        id: agent_id,
        project_id,
        cluster_identifier: cluster_name.to_string(),
        key: sha256_hex(&agent_key),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(now),
        version,
    };
    let cluster_id = if let Some(ref store) = state.pg_store {
        match store.upsert_kubernetes_ai_agent(&created, &agent_key).await {
            Ok(cid) => cid,
            Err(err) => {
                tracing::error!(
                    agent_id = %agent_id,
                    project_id = %project_id,
                    cluster = %cluster_name,
                    error = %err,
                    "failed to persist new Kubernetes AI agent in PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save Kubernetes AI agent registration.",
                );
            }
        }
    } else {
        deterministic_cluster_uuid(project_id, cluster_name)
    };
    state.upsert_kubernetes_ai_agent(created);
    take_cluster_agent_report(&state, agent_id, body.get("posture"), true).await;
    k8s_ai_agent_identity(agent_id, &agent_key, cluster_id)
}

pub(super) fn k8s_ai_agent_identity(agent_id: Uuid, agent_key: &str, cluster_id: Uuid) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "agentId": agent_id,
            "agentKey": agent_key,
            "clusterId": cluster_id,
        })),
    )
        .into_response()
}

pub(super) async fn handle_k8s_ai_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, _) = match authenticate_k8s_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let now = Utc::now();
    state
        .k8s_ai_agents
        .write()
        .entry(agent.id)
        .and_modify(|slot| {
            slot.last_alive = Some(now);
            slot.connection_status = RunnerConnectionStatus::Connected;
        });
    if let Some(ref store) = state.pg_store {
        if let Err(error) = store.heartbeat_kubernetes_ai_agent(agent.id, now).await {
            return storage_failed(&error, "Failed to save the AI agent's heartbeat.");
        }
        if let Some(reported) = posture_of_check_in(&body) {
            let posture = stored_cluster_posture(reported, &agent.cluster_identifier);
            let place = Place::KubernetesCluster;
            take_report(store, place, agent.id, Some(&posture), false).await;
        }
        if state.unused_runner_looks.is_due(agent.id, now) {
            if let Err(error) = store.remove_unused_in_cluster_runner(agent.id, now).await {
                tracing::error!(agent_id = %agent.id, %error, "could not look for the previous in-cluster Runner of a Kubernetes AI agent's cluster");
            }
        }
    }
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

pub(super) async fn handle_k8s_ai_claim_next_job(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, agent_key) = match authenticate_k8s_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let wait_seconds = read_claim_wait_seconds(&body);
    let waited = wait_seconds > 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_seconds);

    let job = loop {
        let now = Utc::now();
        let attempt = if let Some(ref store) = state.pg_store {
            let mut selected = None;
            for _ in 0..8 {
                match store
                    .claim_next_dedicated_ai_agent_job(
                        agent.id,
                        agent.project_id,
                        true,
                        &agent.cluster_identifier,
                        now,
                    )
                    .await
                {
                    Ok(Some(job)) => {
                        let refusal = match state.ai_command_claim_refusal(&job, agent.id).await {
                            Ok(refusal) => refusal,
                            Err(response) => return response,
                        };
                        if let Some(refusal) = refusal {
                            fail_claimed_job(
                                &state,
                                &job,
                                agent.id,
                                &agent_key,
                                refusal.to_string(),
                                now,
                            )
                            .await;
                            continue;
                        }
                        selected = Some(job);
                        break;
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::error!(
                            agent_id = %agent.id,
                            error = %err,
                            "failed to claim next Kubernetes AI agent job from PostgreSQL"
                        );
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Failed to claim next Kubernetes AI agent job.",
                        );
                    }
                }
            }
            selected
        } else {
            state.engine.claim_next_dedicated_ai_agent_job(
                agent.id,
                true,
                &agent.cluster_identifier,
                now,
            )
        };
        if attempt.is_some() {
            break attempt;
        }
        let now_instant = tokio::time::Instant::now();
        if !waited || now_instant >= deadline {
            break None;
        }
        let sleep_for = (deadline - now_instant).min(CLAIM_LONG_POLL_SLICE);
        tokio::time::sleep(sleep_for).await;
    };
    let Some(job) = job else {
        return empty_claim_response(waited);
    };

    (
        StatusCode::OK,
        Json(json!({
            "job": {
                "jobId": job.job_id,
                "origin": job.origin,
                "stepId": job.step_id,
                "stepType": job.step_type,
                "timeoutInMs": job.timeout_in_ms,
                "leaseExpiresAt": job.lease_expires_at,
                "payload": job.payload,
            }
        })),
    )
        .into_response()
}

pub(super) async fn handle_k8s_ai_job_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, _) = match authenticate_k8s_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    job_heartbeat_response(&state, &job_id_str, agent.id, AI_AGENT_JOB_LOST_MESSAGE).await
}

pub(super) async fn handle_k8s_ai_job_result(
    State(state): State<Arc<RunbookServerState>>,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, agent_key) = match authenticate_k8s_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    job_result_response(&state, &job_id_str, agent.id, &agent_key, None, &body).await
}

pub(super) async fn handle_k8s_ai_disconnect(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, _) = match authenticate_k8s_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    state
        .k8s_ai_agents
        .write()
        .entry(agent.id)
        .and_modify(|slot| {
            slot.connection_status = RunnerConnectionStatus::Disconnected;
        });
    if let Some(ref store) = state.pg_store {
        if let Err(error) = store.disconnect_kubernetes_ai_agent(agent.id).await {
            return storage_failed(&error, "Failed to sign the AI agent off.");
        }
    }
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

// ============================================================================
// Resource AI Agent Ingress (`/resource-ai-agent-ingest/*`)
// ============================================================================

pub(super) async fn authenticate_resource_ai_agent(
    state: &RunbookServerState,
    headers: &HeaderMap,
    body: &Value,
) -> Result<(RegisteredResourceAiAgent, String), Response> {
    let (id, key) =
        parse_ai_agent_credentials(headers, body, RESOURCE_AI_AGENT_INVALID_KEY_MESSAGE)?;
    let agent = state
        .load_resource_ai_agent(id)
        .await
        .map_err(|error| storage_failed(&error, "Failed to read the AI agent."))?
        .filter(|a| PgRunbookStore::verify_agent_key(&key, &a.key))
        .ok_or_else(|| {
            json_error(
                StatusCode::UNAUTHORIZED,
                RESOURCE_AI_AGENT_INVALID_KEY_MESSAGE,
            )
        })?;
    Ok((agent, key))
}

pub(super) async fn handle_host_ai_register(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    register_resource_ai_agent_inner(state, headers, raw_body, Some("Host")).await
}

pub(super) async fn handle_resource_ai_register(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    register_resource_ai_agent_inner(state, headers, raw_body, None).await
}

/// Why a Database Agent given a database's id is refused one that is not its project's
/// (`resolveDatabaseServerId`).
pub(super) fn unknown_database_server(pinned: &str) -> String {
    let shown: String = pinned.chars().take(64).collect();
    format!("DATABASE_SERVER_ID \"{shown}\" is not a database in this project. Copy the id from the database's page in OneUptime, or unset DATABASE_SERVER_ID to register the database by its endpoint.")
}

/// The row of the resource a registering agent serves (Node's `resolveResource`): the one whose
/// id it was given, or the one its identity names; none while OneUptime has not seen it - the
/// agent is tied to it at a heartbeat once it has ([`PgRunbookStore::tie_agent_to_resource`]).
pub(super) async fn resource_row_of_agent(
    store: &PgRunbookStore,
    project_id: Uuid,
    resource_type: &str,
    resource_identifier: &str,
    explicit: Option<Uuid>,
) -> Result<Option<Uuid>, Response> {
    let failed = |error: PgRunbookStoreError| {
        tracing::error!(
            project_id = %project_id,
            resource_type = %resource_type,
            error = %error,
            "could not look up the resource an AI agent registers for"
        );
        json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to load the resource this AI agent serves.",
        )
    };
    if resource_type == DATABASE_SERVER_RESOURCE_TYPE {
        let pinned = explicit.or_else(|| Uuid::parse_str(resource_identifier).ok());
        if let Some(pinned) = pinned.map(|id| id.to_string()) {
            return match store
                .find_agent_resource(project_id, resource_type, &pinned)
                .await
            {
                Ok(Some(found)) => Ok(Some(found)),
                Ok(None) => Err((
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "message": unknown_database_server(&pinned),
                        "reason": "resource_not_found",
                    })),
                )
                    .into_response()),
                Err(error) => Err(failed(error)),
            };
        }
    }
    if explicit.is_some() {
        return Ok(explicit);
    }
    store
        .find_agent_resource(project_id, resource_type, resource_identifier)
        .await
        .map_err(failed)
}

pub(super) async fn register_resource_ai_agent_inner(
    state: Arc<RunbookServerState>,
    headers: HeaderMap,
    raw_body: Bytes,
    default_resource_type: Option<&str>,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (project_id, cloud_auth) = match state
        .resolve_registration_auth(&headers, RegistrationSurface::ResourceAiAgent)
        .await
    {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };

    // The kind of resource, as Node's getValidResourceType read it: an enum value in any case or
    // an agent alias, stored as the enum value; anything else is refused.
    let named_type = body
        .get("resourceType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|raw| !raw.is_empty());
    // The host AI agent's own route serves hosts when the agent names no kind.
    let parsed_type = match named_type {
        Some(raw) => AiResourceType::parse(raw),
        None => default_resource_type.and_then(AiResourceType::parse),
    };
    let Some(parsed_type) = parsed_type else {
        let aliases: Vec<&str> = AiResourceType::ALL
            .iter()
            .map(|known| known.info().agent_alias)
            .collect();
        return registration_refused(
            "resource_type_invalid",
            &format!(
                "The agent did not say which kind of resource it serves{}. Set ONEUPTIME_AI_AGENT_RESOURCE_TYPE on the agent to one of: {}.",
                named_type.map_or_else(String::new, |raw| format!(
                    " (\"{}\" is not one OneUptime knows)",
                    ou_resource_policy::core::utf16_prefix(raw, 64)
                )),
                aliases.join(", ")
            ),
        );
    };
    // A Cloud AI agent's key connects a Cloud AI agent, and nothing else.
    if cloud_auth.is_some() && !parsed_type.is_cloud() {
        return registration_refused(
            "resource_type_invalid",
            &format!(
                "This key was made for a cloud account's Cloud AI agent, and connects no {}'s agent. Set ONEUPTIME_AI_AGENT_RESOURCE_TYPE to the cloud of the account it was made for, or give the agent the telemetry ingestion key its collector uses.",
                parsed_type.info().sentence_name
            ),
        );
    }
    let resource_type = parsed_type.info().wire_name;

    let resource_identifier_owned: String = match body
        .get("resourceIdentifier")
        .or_else(|| body.get("hostIdentifier"))
        .or_else(|| body.get("hostName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(ident) => ident.to_string(),
        None => match cloud_auth.as_ref() {
            Some(ca) => ca.account_id.clone(),
            None => {
                return json_error(StatusCode::BAD_REQUEST, "resourceIdentifier is required.");
            }
        },
    };
    let resource_identifier = resource_identifier_owned.as_str();
    let resource_name = body
        .get("resourceName")
        .or_else(|| body.get("hostName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(resource_identifier)
        .to_string();

    // Determine explicit resource UUID (CloudAccount key binds to its own cloudAccountId).
    let body_resource_id = body
        .get("resourceId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let explicit_resource_id = if let Some(ref ca) = cloud_auth {
        if let Some(req_rid) = body_resource_id {
            if req_rid != ca.cloud_account_id {
                return json_error(
                    StatusCode::FORBIDDEN,
                    "This Cloud AI agent key only registers its own cloud account.",
                );
            }
        }
        Some(ca.cloud_account_id)
    } else {
        body_resource_id
    };

    // The row of the resource the agent names, so its page shows it and what it may serve is
    // known: a database an agent was given by its id must be the project's.
    let explicit_resource_id = if cloud_auth.is_some() {
        explicit_resource_id
    } else if let Some(ref store) = state.pg_store {
        match resource_row_of_agent(
            store,
            project_id,
            resource_type,
            resource_identifier,
            explicit_resource_id,
        )
        .await
        {
            Ok(found) => found,
            Err(refusal) => return refusal,
        }
    } else {
        explicit_resource_id
    };

    let prev_key = body
        .get("previousAgentKey")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty());
    let version = body
        .get("agentVersion")
        .and_then(Value::as_str)
        .filter(|version| !version.is_empty())
        .map(ToOwned::to_owned);
    let now = Utc::now();

    // Node's ResourceAiAgentService.register: one agent per resource,
    // re-keyed in place, so the key it held stops letting anyone in;
    // PostgreSQL-first read + 40s silent reconnect takeover (#14471).
    let existing = if let Some(ref store) = state.pg_store {
        match store
            .find_resource_ai_agent(
                project_id,
                resource_type,
                resource_identifier,
                explicit_resource_id,
            )
            .await
        {
            Ok(found) => found,
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    resource_type = %resource_type,
                    resource_identifier = %resource_identifier,
                    error = %err,
                    "failed to query existing Resource AI agent in PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to load Resource AI agent registration.",
                );
            }
        }
    } else {
        state
            .resource_ai_agents
            .read()
            .values()
            .find(|a| {
                a.project_id == project_id
                    && a.resource_type == resource_type
                    && a.resource_identifier == resource_identifier
            })
            .cloned()
    };
    if let Some(mut ex) = existing {
        let continuity = prev_key.is_some_and(|pk| PgRunbookStore::verify_agent_key(pk, &ex.key));
        let silent_takeover = is_silent_takeover_allowed(ex.last_alive, now);
        if ex.connection_status == RunnerConnectionStatus::Connected
            && !continuity
            && !silent_takeover
        {
            return json_error_with_retry_after(
                StatusCode::FORBIDDEN,
                json!({
                    "message": format!(
                        "Another resource AI agent for the {resource_type} \"{resource_identifier}\" is online. If it is the one this agent replaces, this agent takes its place as soon as it signs off, or once it has sent nothing for {AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS} seconds (a container that was removed with rm -f, killed or crashed); the agent retries on its own. If it lasts, make sure only one resource AI agent is installed for \"{resource_identifier}\"."
                    ),
                    "reason": "previous_instance_online",
                    "retryAfterSeconds": REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
                }),
                REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
            );
        }
        let agent_key = generate_webhook_secret_key();
        ex.key = sha256_hex(&agent_key);
        ex.resource_identifier = resource_identifier.to_string();
        ex.resource_name = resource_name.clone();
        ex.connection_status = RunnerConnectionStatus::Connected;
        ex.last_alive = Some(now);
        if version.is_some() {
            ex.version = version;
        }
        let resource_id = if let Some(ref store) = state.pg_store {
            match store
                .upsert_resource_ai_agent(&ex, &agent_key, explicit_resource_id)
                .await
            {
                Ok(rid) => rid,
                Err(err) => {
                    tracing::error!(
                        agent_id = %ex.id,
                        project_id = %project_id,
                        resource_type = %resource_type,
                        resource_identifier = %resource_identifier,
                        error = %err,
                        "failed to persist rotated Resource AI agent key in PostgreSQL"
                    );
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to save Resource AI agent registration.",
                    );
                }
            }
        } else {
            explicit_resource_id.unwrap_or_else(|| {
                deterministic_resource_uuid(project_id, resource_type, resource_identifier)
            })
        };
        state.upsert_resource_ai_agent(ex.clone());
        let reported = body.get("posture").unwrap_or(&Value::Null);
        take_resource_agent_report(&state, &ex, Some(reported), false).await;
        return resource_ai_agent_identity(ex.id, &agent_key, resource_id, &resource_name);
    }

    if let Some(ref store) = state.pg_store {
        let named = format!("{resource_type} \"{resource_identifier}\"");
        if let Err(refusal) =
            assert_agent_may_be_created(store, AiAgentTable::Resource, project_id, &named).await
        {
            return refusal;
        }
    }
    let agent_id = Uuid::new_v4();
    let agent_key = generate_webhook_secret_key();
    let created = RegisteredResourceAiAgent {
        id: agent_id,
        project_id,
        resource_type: resource_type.to_string(),
        resource_identifier: resource_identifier.to_string(),
        resource_name: resource_name.clone(),
        key: sha256_hex(&agent_key),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(now),
        version,
    };
    let resource_id = if let Some(ref store) = state.pg_store {
        match store
            .upsert_resource_ai_agent(&created, &agent_key, explicit_resource_id)
            .await
        {
            Ok(rid) => rid,
            Err(err) => {
                tracing::error!(
                    agent_id = %agent_id,
                    project_id = %project_id,
                    resource_type = %resource_type,
                    resource_identifier = %resource_identifier,
                    error = %err,
                    "failed to persist new Resource AI agent in PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save Resource AI agent registration.",
                );
            }
        }
    } else {
        explicit_resource_id.unwrap_or_else(|| {
            deterministic_resource_uuid(project_id, resource_type, resource_identifier)
        })
    };
    state.upsert_resource_ai_agent(created.clone());
    // A registration that says nothing of itself keeps a posture that allows nothing.
    let reported = body.get("posture").unwrap_or(&Value::Null);
    take_resource_agent_report(&state, &created, Some(reported), true).await;
    resource_ai_agent_identity(agent_id, &agent_key, resource_id, &resource_name)
}

pub(super) fn resource_ai_agent_identity(
    agent_id: Uuid,
    agent_key: &str,
    resource_id: Uuid,
    resource_name: &str,
) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "agentId": agent_id,
            "agentKey": agent_key,
            "resourceId": resource_id,
            "resourceName": resource_name,
        })),
    )
        .into_response()
}

pub(super) async fn handle_resource_ai_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, _) = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let now = Utc::now();
    state
        .resource_ai_agents
        .write()
        .entry(agent.id)
        .and_modify(|slot| {
            slot.last_alive = Some(now);
            slot.connection_status = RunnerConnectionStatus::Connected;
        });
    let mut is_first = false;
    if let Some(ref store) = state.pg_store {
        if let Err(error) = store.heartbeat_resource_ai_agent(agent.id, now).await {
            return storage_failed(&error, "Failed to save the AI agent's heartbeat.");
        }
        // An agent that registered before its resource was seen is tied to it once it is.
        match store.tie_agent_to_resource(agent.id).await {
            Ok(tied) => is_first = tied.is_some(),
            Err(err) => {
                tracing::warn!(agent_id = %agent.id, error = %err, "could not tie an AI agent to its resource");
            }
        }
    }
    take_resource_agent_report(&state, &agent, posture_of_check_in(&body), is_first).await;
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

pub(super) async fn handle_resource_ai_claim_next_job(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, agent_key) = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let wait_seconds = read_claim_wait_seconds(&body);
    let waited = wait_seconds > 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_seconds);

    let job = loop {
        let now = Utc::now();
        let attempt = if let Some(ref store) = state.pg_store {
            let mut selected = None;
            for _ in 0..8 {
                match store
                    .claim_next_dedicated_ai_agent_job(
                        agent.id,
                        agent.project_id,
                        false,
                        &agent.resource_identifier,
                        now,
                    )
                    .await
                {
                    Ok(Some(job)) => {
                        let refusal = match state.ai_command_claim_refusal(&job, agent.id).await {
                            Ok(refusal) => refusal,
                            Err(response) => return response,
                        };
                        if let Some(refusal) = refusal {
                            fail_claimed_job(
                                &state,
                                &job,
                                agent.id,
                                &agent_key,
                                refusal.to_string(),
                                now,
                            )
                            .await;
                            continue;
                        }
                        selected = Some(job);
                        break;
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::error!(
                            agent_id = %agent.id,
                            error = %err,
                            "failed to claim next Resource AI agent job from PostgreSQL"
                        );
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Failed to claim next Resource AI agent job.",
                        );
                    }
                }
            }
            selected
        } else {
            state.engine.claim_next_dedicated_ai_agent_job(
                agent.id,
                false,
                &agent.resource_identifier,
                now,
            )
        };
        if attempt.is_some() {
            break attempt;
        }
        let now_instant = tokio::time::Instant::now();
        if !waited || now_instant >= deadline {
            break None;
        }
        let sleep_for = (deadline - now_instant).min(CLAIM_LONG_POLL_SLICE);
        tokio::time::sleep(sleep_for).await;
    };
    let Some(job) = job else {
        return empty_claim_response(waited);
    };

    // Refuse any ResourceCommand payload that carries credential fields.
    if payload_carries_credential_field(&job.payload) {
        fail_claimed_job(
            &state,
            &job,
            agent.id,
            &agent_key,
            RESOURCE_AGENT_CREDENTIAL_REFUSAL.to_string(),
            Utc::now(),
        )
        .await;
        return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
    }

    (
        StatusCode::OK,
        Json(json!({
            "job": {
                "jobId": job.job_id,
                "origin": job.origin,
                "stepId": job.step_id,
                "stepType": job.step_type,
                "timeoutInMs": job.timeout_in_ms,
                "leaseExpiresAt": job.lease_expires_at,
                "payload": job.payload,
            }
        })),
    )
        .into_response()
}

pub(super) async fn handle_resource_ai_job_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, _) = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    job_heartbeat_response(&state, &job_id_str, agent.id, AI_AGENT_JOB_LOST_MESSAGE).await
}

pub(super) async fn handle_resource_ai_job_result(
    State(state): State<Arc<RunbookServerState>>,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, agent_key) = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    // The program it ran is read with its own rules too, whatever the agent did (Node's
    // getResourceCommandOf).
    job_result_response(
        &state,
        &job_id_str,
        agent.id,
        &agent_key,
        Some(&agent.resource_type),
        &body,
    )
    .await
}

pub(super) async fn handle_resource_ai_disconnect(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, _) = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    state
        .resource_ai_agents
        .write()
        .entry(agent.id)
        .and_modify(|slot| {
            slot.connection_status = RunnerConnectionStatus::Disconnected;
        });
    if let Some(ref store) = state.pg_store {
        if let Err(error) = store.disconnect_resource_ai_agent(agent.id).await {
            return storage_failed(&error, "Failed to sign the AI agent off.");
        }
    }
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

/// What a Database Agent asking for its databases' Data Observability work, or reporting
/// what it read, is answered once it is who it says it is, where no desk serves the
/// conversation (a server built without one): 501 with `code: api_missing` is what an agent
/// reads as "this server has no Data Observability", and it asks again later.
pub const DATA_OBSERVABILITY_NOT_SERVED_MESSAGE: &str =
    "Data Observability is not served by this OneUptime server yet.";

/// `POST /resource-ai-agent-ingest/data-observability/work` and the host agent's: the agent's
/// due databases, claimed for it (`{ stores: DatabaseAgentWork[] }`).
pub(super) async fn handle_db_agent_work(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let agent = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok((agent, _)) => agent,
        Err(refused) => return refused,
    };
    let Some(desk) = state.data_observability_desk() else {
        return data_observability_not_served();
    };
    match desk.work(agent.id, agent.project_id).await {
        Ok(answer) => (StatusCode::OK, Json(answer)).into_response(),
        Err(error) => {
            tracing::error!(agent_id = %agent.id, error = %error, "Data Observability work could not be handed out");
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Data Observability work could not be handed out.",
            )
        }
    }
}

/// `POST /resource-ai-agent-ingest/data-observability/result` and the host agent's: what one
/// collection read, recorded for a database of the agent's own server and project.
pub(super) async fn handle_db_agent_result(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let agent = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok((agent, _)) => agent,
        Err(refused) => return refused,
    };
    let Some(desk) = state.data_observability_desk() else {
        return data_observability_not_served();
    };
    match desk.result(agent.id, agent.project_id, &body).await {
        Ok(Ok(answer)) => (StatusCode::OK, Json(answer)).into_response(),
        Ok(Err(refusal)) => json_error(StatusCode::BAD_REQUEST, &refusal),
        Err(error) => {
            tracing::error!(agent_id = %agent.id, error = %error, "a Data Observability collection could not be recorded");
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The Data Observability collection could not be recorded.",
            )
        }
    }
}

pub(super) fn data_observability_not_served() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "message": DATA_OBSERVABILITY_NOT_SERVED_MESSAGE,
            "code": "api_missing",
        })),
    )
        .into_response()
}

/// What an agent's heartbeat says of the agent; one that says nothing leaves what it said last.
fn posture_of_check_in(body: &Value) -> Option<&Value> {
    body.get("posture").filter(|posture| posture.is_object())
}

/// Takes what the Kubernetes AI agent `agent_id` reports about itself as it registers
/// (`KubernetesAiAgentService.register`).
async fn take_cluster_agent_report(
    state: &RunbookServerState,
    agent_id: Uuid,
    reported: Option<&Value>,
    is_first: bool,
) {
    // Its cluster is called as the cluster's own row says.
    let agent = state.load_k8s_ai_agent(agent_id).await;
    let agent = agent.inspect_err(|error| {
        tracing::warn!(%agent_id, %error, "could not keep what an AI agent reports about itself");
    });
    let Ok(Some(agent)) = agent else {
        return;
    };
    let reported = reported.unwrap_or(&Value::Null);
    let posture = stored_cluster_posture(reported, &agent.cluster_identifier);
    if let Some(store) = &state.pg_store {
        let place = Place::KubernetesCluster;
        take_report(store, place, agent_id, Some(&posture), is_first).await;
    }
}

/// Takes what a resource's AI agent reports about itself, if it does, and settles what AI may
/// do on the resource when it `is_first` seen there.
async fn take_resource_agent_report(
    state: &RunbookServerState,
    agent: &RegisteredResourceAiAgent,
    reported: Option<&Value>,
    is_first: bool,
) {
    let kind = resource_ai_access::AiResourceType::from_name(&agent.resource_type);
    let (Some(store), Some(kind)) = (&state.pg_store, kind) else {
        return;
    };
    let posture = reported
        .map(|reported| stored_posture(reported, &agent.resource_type, &agent.resource_identifier));
    if posture.is_some() || is_first {
        let place = Place::Resource(kind);
        take_report(store, place, agent.id, posture.as_ref(), is_first).await;
    }
}

/// Keeps `posture` on the row of the agent `agent_id`, and lets what the agent was told decide
/// what AI may do in its place. Best-effort: by then the agent is registered, or its check-in
/// taken.
async fn take_report(
    store: &PgRunbookStore,
    place: Place,
    agent_id: Uuid,
    posture: Option<&Value>,
    is_first: bool,
) {
    let table = match place {
        Place::KubernetesCluster => AiAgentTable::Kubernetes,
        Place::Resource(_) => AiAgentTable::Resource,
    };
    if let Some(posture) = posture {
        if let Err(err) = store.set_ai_agent_posture(table, agent_id, posture).await {
            tracing::warn!(%agent_id, error = %err, "could not keep what an AI agent reports about itself");
            return;
        }
    }
    store.settle_ai_access(place, agent_id, is_first).await;
}

pub(super) fn parse_job_result_payload(body: &Value) -> RunnerJobResult {
    let success = body
        .get("success")
        .and_then(Value::as_bool)
        .or_else(|| {
            body.get("status")
                .and_then(Value::as_str)
                .map(|s| s.eq_ignore_ascii_case("Succeeded") || s.eq_ignore_ascii_case("Completed"))
        })
        .unwrap_or(false);
    RunnerJobResult {
        success,
        output: body
            .get("output")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        structured_output: None,
        exit_code: body
            .get("exitCode")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok()),
        error_message: body
            .get("errorMessage")
            .or_else(|| body.get("error"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    }
}

/// Why a resource command carrying a credential is failed instead of served
/// (Node's `ResourceAiAgentIngressAPI.CREDENTIAL_REFUSAL`).
pub(super) const RESOURCE_AGENT_CREDENTIAL_REFUSAL: &str = "This command carries a credential, and a resource AI agent runs commands only with the credentials of its own environment. It was not run.";

/// Node's `getClaimRefusal`: a credential field carries one unless it is
/// absent, `null` or the empty string.
pub(super) fn payload_carries_credential_field(payload: &Value) -> bool {
    let Some(obj) = payload.as_object() else {
        return false;
    };
    RESOURCE_AGENT_CREDENTIAL_PAYLOAD_FIELDS
        .iter()
        .any(|field| {
            obj.get(*field)
                .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
        })
}
