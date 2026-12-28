//! Kubernetes AI Agent (`/kubernetes-ai-agent-ingest/*`) and Resource AI Agent (`/resource-ai-agent-ingest/*`) ingress handlers.

use super::*;
use crate::agent_identity::{database_not_added, identity_of, kept_version, resource_to_add};
use crate::agent_posture::{stored_cluster_posture, stored_posture};
use crate::cloud_account_agent::{CloudAgent, Refused, Saved};
use crate::engine::RunnerConnectionStatus;
use crate::governance::{generate_webhook_secret_key, RunnerJobResult};
use crate::pg_store::{
    deterministic_cluster_uuid, deterministic_resource_uuid, sha256_hex, AiAgentTable,
    PgRunbookStore, PgRunbookStoreError,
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
use ou_resource_policy::cloud_catalog::CloudProvider;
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
    keeps_its_place(state, AiAgentTable::Kubernetes, agent.id).await;
    Ok((agent, key))
}

/// The agent `agent_id` was heard from: another one that was refused its place stays out. A
/// request goes on when that could not be kept.
async fn keeps_its_place(state: &RunbookServerState, table: AiAgentTable, agent_id: Uuid) {
    let Some(store) = &state.pg_store else {
        return;
    };
    let answered = store.agent_answers_for_its_place(table, agent_id, Utc::now());
    if let Err(error) = answered.await {
        tracing::error!(%agent_id, %error, "could not keep that an AI agent was heard from after another was refused its place");
    }
}

/// Lets another agent take the place of the agent `id` of `table`, whose key it does not present,
/// when that one signed off, is offline, or did not answer the last refusal. It is refused with
/// `message` otherwise, and told when to ask again.
async fn takes_place_of(
    state: &RunbookServerState,
    table: AiAgentTable,
    (id, status, last_alive): (Uuid, RunnerConnectionStatus, Option<DateTime<Utc>>),
    message: &str,
    now: DateTime<Utc>,
) -> Result<(), Response> {
    if !is_ai_agent_online(last_alive, status, now) {
        return Ok(());
    }
    let unanswered_since = match &state.pg_store {
        Some(store) => store
            .refuse_place_of_agent(table, id, now)
            .await
            .map_err(|error| {
                storage_failed(&error, "Failed to load the AI agent's registration.")
            })?,
        // Without PostgreSQL no refusal is kept: the last heartbeat stands in for it.
        None => last_alive,
    };
    let Some(seconds) = unanswered_since.and_then(|since| asks_again_in(since, now)) else {
        tracing::info!(agent_id = %id, "an AI agent sent nothing after another was refused its place, which takes it now");
        return Ok(());
    };
    tracing::warn!(agent_id = %id, "refused another AI agent the place of one that is online: it did not present that one's key");
    Err(json_error_with_retry_after(
        StatusCode::FORBIDDEN,
        json!({
            "message": message,
            "reason": "previous_instance_online",
            "retryAfterSeconds": seconds,
        }),
        seconds,
    ))
}

/// In how many seconds an agent that was refused asks again (`getTakeoverRetryAfterSeconds`):
/// a second after the one it wants to replace, unheard since `unanswered_since`, has had
/// [`AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS`] to answer. None once it has.
fn asks_again_in(unanswered_since: DateTime<Utc>, now: DateTime<Utc>) -> Option<u64> {
    let waited = now.signed_duration_since(unanswered_since);
    let waited = waited.num_milliseconds().max(0).unsigned_abs();
    let left = (AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS * 1000).saturating_sub(waited);
    (left > 0).then(|| left.div_ceil(1000) + 1)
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
    let registers_with = match state
        .resolve_registration_auth(&headers, TelemetryIngestSurface::KubernetesAiAgent)
        .await
    {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };
    let (project_id, ingestion_key_id) =
        (registers_with.project_id, registers_with.ingestion_key_id);
    let cluster_name = match valid_k8s_ai_agent_cluster_name(&body) {
        Ok(cluster_name) => cluster_name,
        Err(refusal) => return refusal,
    };
    let prev_key = body
        .get("previousAgentKey")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty());
    let version = kept_version(body.get("agentVersion").and_then(Value::as_str));
    let version = version.map(ToOwned::to_owned);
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
    // it is online and answers, only a registration presenting that key is
    // admitted.
    if let Some(mut ex) = existing {
        if !prev_key.is_some_and(|key| PgRunbookStore::verify_agent_key(key, &ex.key)) {
            let message = format!("Another Kubernetes AI agent for cluster \"{cluster_name}\" is online. If it is the pod this one replaces, this agent takes its place as soon as it signs off, or once it has sent nothing for {AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS} seconds (a pod that was deleted with --force, OOM-killed or lost with its node); the agent retries on its own. If it lasts, make sure only one kubernetes-agent release uses clusterName \"{cluster_name}\".");
            let present = (ex.id, ex.connection_status, ex.last_alive);
            let table = AiAgentTable::Kubernetes;
            if let Err(refusal) = takes_place_of(&state, table, present, &message, now).await {
                return refusal;
            }
        }
        let agent_key = generate_webhook_secret_key();
        ex.key = sha256_hex(&agent_key);
        ex.connection_status = RunnerConnectionStatus::Connected;
        ex.last_alive = Some(now);
        if version.is_some() {
            ex.version = version;
        }
        let cluster_id = if let Some(ref store) = state.pg_store {
            match store
                .upsert_kubernetes_ai_agent(&ex, &agent_key, ingestion_key_id)
                .await
            {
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
        connected(&state, Some(Place::KubernetesCluster), ex.id).await;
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
        match store
            .upsert_kubernetes_ai_agent(&created, &agent_key, ingestion_key_id)
            .await
        {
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
    connected(&state, Some(Place::KubernetesCluster), agent_id).await;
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
    if !is_ai_agent_online(agent.last_alive, agent.connection_status, now) {
        connected(&state, Some(Place::KubernetesCluster), agent.id).await;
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
    keeps_its_place(state, AiAgentTable::Resource, agent.id).await;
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

/// The row of the resource called `identity` that a registering agent of `kind` serves (Node's
/// `resolveResource`), added when OneUptime does not have it yet; for a database that is
/// `pinned`, the one with that id. An id any other agent sends is not asked: where it runs
/// decides what it serves. A cloud account's is [`cloud_account_of_agent`].
async fn resource_row_of_agent(
    store: &PgRunbookStore,
    project_id: Uuid,
    kind: AiResourceType,
    identity: &str,
    pinned: Option<&str>,
    posture: &Value,
) -> Result<Uuid, Response> {
    const FAILED: &str = "Failed to load the resource this AI agent serves.";
    let resource_type = kind.info().wire_name;
    let find = |identity: String| async move {
        let found = store.find_agent_resource(project_id, resource_type, &identity);
        found.await.map_err(|error| storage_failed(&error, FAILED))
    };
    if kind == AiResourceType::DatabaseServer {
        let is_an_id = Uuid::parse_str(identity).is_ok();
        if let Some(pinned) = pinned.or_else(|| is_an_id.then_some(identity)) {
            let found = match Uuid::parse_str(pinned) {
                Ok(id) => find(id.to_string()).await?,
                Err(_) => None,
            };
            return found.ok_or_else(|| {
                registration_refused("resource_not_found", &unknown_database_server(pinned))
            });
        }
    }
    if let Some(found) = find(identity.to_string()).await? {
        return Ok(found);
    }
    let refusal = |refused: Refused| registration_refused(refused.reason, &refused.message);
    let resource = resource_to_add(kind, identity, posture).map_err(refusal)?;
    let added = store.add_agent_resource(project_id, &resource).await;
    match added.map_err(|error| storage_failed(&error, FAILED))? {
        Some(added) => Ok(added),
        None if resource.database.is_some() => Err(refusal(database_not_added(&resource))),
        None => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, FAILED)),
    }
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
    let RegistrationAuth {
        project_id,
        own_key,
        ingestion_key_id,
    } = match state
        .resolve_registration_auth(&headers, TelemetryIngestSurface::ResourceAiAgent)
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
    if own_key.is_some() && !parsed_type.is_cloud() {
        return registration_refused(
            "resource_type_invalid",
            &format!(
                "This key was made for a cloud account's Cloud AI agent, and connects no {}'s agent. Set ONEUPTIME_AI_AGENT_RESOURCE_TYPE to the cloud of the account it was made for, or give the agent the telemetry ingestion key its collector uses.",
                parsed_type.info().sentence_name
            ),
        );
    }
    let resource_type = parsed_type.info().wire_name;

    let text = |fields: &[&str]| {
        let sent = fields.iter().find_map(|field| body.get(*field));
        let text = sent.and_then(Value::as_str).map(str::trim);
        text.filter(|text| !text.is_empty())
    };
    let reported = text(&["resourceIdentifier", "hostIdentifier", "hostName"]);
    let pinned = text(&["resourceId"]);
    let pinned_id = pinned.and_then(|id| Uuid::parse_str(id).ok());
    let version = kept_version(text(&["agentVersion"]));
    // A registration that says nothing of itself keeps a posture that allows nothing.
    let posture = body.get("posture").unwrap_or(&Value::Null);
    let now = Utc::now();

    // What the agent serves, and for a cloud account the hash of the account's own key it came
    // with. A key that only this server's memory knows names its account by itself.
    let is_known_key = own_key.as_ref().is_none_or(|key| key.key_hash.is_some());
    let cloud = CloudProvider::of(parsed_type).filter(|_| is_known_key);
    let (resource_identifier, resource_id, account) = match (&state.pg_store, cloud) {
        (Some(store), Some(cloud)) => {
            let runs_in = reported.unwrap_or_default().to_lowercase();
            let agent = CloudAgent {
                project_id,
                kind: parsed_type,
                cloud,
                runs_in: &runs_in,
                meant_for: own_key
                    .as_ref()
                    .map(|key| key.cloud_account_id)
                    .or(pinned_id),
                has_own_key: own_key.is_some(),
                version,
            };
            match cloud_account_of_agent(store, &agent).await {
                Ok((id, identifier)) => (identifier, Some(id), Some(id)),
                Err(refusal) => return refusal,
            }
        }
        (store, _) => {
            let identity = match identity_of(parsed_type, reported) {
                Ok(identity) => identity,
                Err(refused) => return registration_refused(refused.reason, &refused.message),
            };
            let row = match (&own_key, store) {
                (Some(key), _) => Ok(Some(key.cloud_account_id)),
                (None, None) => Ok(pinned_id),
                (None, Some(store)) => {
                    let (kind, named) = (parsed_type, &identity);
                    resource_row_of_agent(store, project_id, kind, named, pinned, posture)
                        .await
                        .map(Some)
                }
            };
            match row {
                Ok(row) => (identity, row, None),
                Err(refusal) => return refusal,
            }
        }
    };
    let resource_name = text(&["resourceName", "hostName"])
        .unwrap_or(&resource_identifier)
        .to_string();

    // Node's ResourceAiAgentService.register: one agent per resource, re-keyed in place, so the
    // key it held stops letting anyone in; read from PostgreSQL first (#14471).
    let existing = match &state.pg_store {
        Some(store) => {
            let found = store
                .find_resource_ai_agent(
                    project_id,
                    resource_type,
                    &resource_identifier,
                    resource_id,
                )
                .await;
            match found {
                Ok(found) => found,
                Err(error) => {
                    return storage_failed(&error, "Failed to load Resource AI agent registration.")
                }
            }
        }
        None => state
            .resource_ai_agents
            .read()
            .values()
            .find(|a| {
                a.project_id == project_id
                    && a.resource_type == resource_type
                    && a.resource_identifier == resource_identifier
            })
            .cloned(),
    };
    let is_first = existing.is_none();
    let named = format!("{resource_type} \"{resource_identifier}\"");
    let mut agent = match existing {
        Some(agent) => {
            let previous_key = body.get("previousAgentKey").and_then(Value::as_str);
            if !previous_key.is_some_and(|key| PgRunbookStore::verify_agent_key(key, &agent.key)) {
                let message = format!("Another resource AI agent for the {named} is online. If it is the one this agent replaces, this agent takes its place as soon as it signs off, or once it has sent nothing for {AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS} seconds (a container that was removed with rm -f, killed or crashed); the agent retries on its own. If it lasts, make sure only one resource AI agent is installed for \"{resource_identifier}\".");
                let present = (agent.id, agent.connection_status, agent.last_alive);
                let table = AiAgentTable::Resource;
                if let Err(refusal) = takes_place_of(&state, table, present, &message, now).await {
                    return refusal;
                }
            }
            agent
        }
        None => {
            if let Some(store) = &state.pg_store {
                let may_be_created =
                    assert_agent_may_be_created(store, AiAgentTable::Resource, project_id, &named);
                if let Err(refusal) = may_be_created.await {
                    return refusal;
                }
            }
            RegisteredResourceAiAgent {
                id: Uuid::new_v4(),
                project_id,
                resource_type: resource_type.to_string(),
                resource_identifier: String::new(),
                resource_name: String::new(),
                key: String::new(),
                connection_status: RunnerConnectionStatus::Connected,
                last_alive: None,
                version: None,
            }
        }
    };
    let agent_key = generate_webhook_secret_key();
    agent.key = sha256_hex(&agent_key);
    agent.resource_identifier = resource_identifier;
    agent.resource_name = resource_name;
    agent.connection_status = RunnerConnectionStatus::Connected;
    agent.last_alive = Some(now);
    agent.version = version.map(ToOwned::to_owned).or(agent.version);

    let own_key = own_key.and_then(|key| key.key_hash);
    let mut new_key = None;
    let saved = match (&state.pg_store, account) {
        (Some(store), Some(account)) => {
            let own_key = own_key.as_deref();
            let saved = store.save_cloud_agent(&agent, account, own_key, ingestion_key_id, now);
            match saved.await {
                Ok(Saved::Connected(key)) => {
                    new_key = key;
                    Ok(account)
                }
                // Its key was replaced or revoked while it registered, or one was asked for.
                Ok(Saved::Refused) if own_key.is_some() => {
                    return json_error(StatusCode::UNAUTHORIZED, CLOUD_AI_AGENT_KEY_REFUSED_MESSAGE)
                }
                Ok(Saved::Refused) => {
                    let refused = Refused::own_key_required(account);
                    return registration_refused(refused.reason, &refused.message);
                }
                Err(error) => Err(error),
            }
        }
        (Some(store), None) => {
            store
                .upsert_resource_ai_agent(&agent, &agent_key, resource_id, ingestion_key_id)
                .await
        }
        (None, _) => Ok(resource_id.unwrap_or_else(|| {
            deterministic_resource_uuid(project_id, resource_type, &agent.resource_identifier)
        })),
    };
    let resource_id = match saved {
        Ok(resource_id) => resource_id,
        Err(error) => {
            return storage_failed(&error, "Failed to save Resource AI agent registration.")
        }
    };
    state.upsert_resource_ai_agent(agent.clone());
    take_resource_agent_report(&state, &agent, Some(posture), is_first).await;
    connected(&state, place_of(&agent), agent.id).await;
    if let (Some(store), Some(key)) = (&state.pg_store, new_key) {
        store.tell_new_agent_key(&agent, resource_id, key).await;
    }
    resource_ai_agent_identity(agent.id, &agent_key, resource_id, &agent.resource_name)
}

/// The id of the cloud account `agent` connects, and the id its cloud gives it; or the refusal,
/// which the account the agent was meant for keeps.
async fn cloud_account_of_agent(
    store: &PgRunbookStore,
    agent: &CloudAgent<'_>,
) -> Result<(Uuid, String), Response> {
    let accounts = store
        .accounts_of_cloud_agent(agent)
        .await
        .map_err(|error| {
            storage_failed(&error, "Failed to load the resource this AI agent serves.")
        })?;
    match agent.account(&accounts) {
        Ok(account) => Ok((account.id, account.account_id.clone())),
        Err(refused) => {
            store.note_refused_cloud_agent(agent, &refused).await;
            Err(registration_refused(refused.reason, &refused.message))
        }
    }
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
    if is_first || !is_ai_agent_online(agent.last_alive, agent.connection_status, now) {
        connected(&state, place_of(&agent), agent.id).await;
    }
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
    let (Some(store), Some(place)) = (&state.pg_store, place_of(agent)) else {
        return;
    };
    let posture = reported
        .map(|reported| stored_posture(reported, &agent.resource_type, &agent.resource_identifier));
    if posture.is_some() || is_first {
        take_report(store, place, agent.id, posture.as_ref(), is_first).await;
    }
}

/// The kind of place a resource's AI agent works in.
fn place_of(agent: &RegisteredResourceAiAgent) -> Option<Place> {
    resource_ai_access::AiResourceType::from_name(&agent.resource_type).map(Place::Resource)
}

/// What waited for the agent `agent_id` of a `place` goes on: it registered, or reported again
/// after it had stopped.
async fn connected(state: &RunbookServerState, place: Option<Place>, agent_id: Uuid) {
    if let (Some(store), Some(place)) = (&state.pg_store, place) {
        store.agent_connected(place, agent_id).await;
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
