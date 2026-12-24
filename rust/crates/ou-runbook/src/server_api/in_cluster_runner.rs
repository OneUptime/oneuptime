//! `POST /runner-ingest/register-kubernetes-agent`: a cluster's in-cluster Runner registers. What
//! it may do is in [`crate::in_cluster_runner`].

use super::*;
use crate::engine::RunnerConnectionStatus;
use crate::governance::generate_webhook_secret_key;
use crate::in_cluster_runner::{
    named_cluster, reported_posture, runner_name, Admission, Binding, Holdings, KnownRunner,
    Refusal, Registered, Registration,
};
use crate::kubectl_step::normalize_cluster_identifier;
use crate::pg_store::deterministic_cluster_uuid;
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

pub(super) async fn handle_register_kubernetes_agent(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(body) => body,
            Err(refusal) => return refusal,
        };
    let project_id = match state.resolve_telemetry_ingest_project(&headers).await {
        Ok(project_id) => project_id,
        Err(refusal) => return refusal,
    };
    let cluster = match named_cluster(&body) {
        Ok(cluster) => cluster,
        Err(refusal) => return refused(project_id, "", refusal),
    };
    let text = |field: &str| {
        body.get(field)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let asked = Registration {
        project_id,
        cluster,
        agent_version: text("agentVersion"),
        previous_key: text("previousRunnerKey"),
        posture: reported_posture(&body, cluster),
        now: Utc::now(),
    };
    let answer = match &state.pg_store {
        Some(store) => match store.register_in_cluster_runner(&asked).await {
            Ok(answer) => answer,
            Err(error) => {
                tracing::error!(%project_id, cluster, %error, "a cluster's in-cluster Runner could not be registered");
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save kubernetes-agent Runner registration.",
                );
            }
        },
        None => state.register_in_cluster_runner(&asked),
    };
    let registered = match answer {
        Ok(registered) => registered,
        Err(refusal) => return refused(project_id, cluster, refusal),
    };
    // What this process keeps of the Runner for while PostgreSQL cannot be read.
    state.load_runner(registered.runner_id).await;
    state.engine.record_runner_heartbeat(
        registered.runner_id,
        asked.now,
        RunnerConnectionStatus::Connected,
    );
    Json(json!({
        "runnerId": registered.runner_id,
        "runnerKey": registered.runner_key,
        "clusterId": registered.cluster_id,
        "isBoundToCluster": registered.binding.is_bound(),
        "bindingState": registered.binding.name(),
        "capabilities": {
            "canRunRunbooks": false,
            "canRunCodeFixTasks": false,
            "canRunAiCommands": true,
        },
    }))
    .into_response()
}

/// A refusal as the Runner reads it (`RunnerIngressAPI.sendRegistrationRefusal`): what it is
/// about, and when to try again where it ends by itself.
fn refused(project_id: Uuid, cluster: &str, refusal: Refusal) -> Response {
    let Refusal {
        status,
        message,
        reason,
        retry_after_seconds,
    } = refusal;
    tracing::warn!(%project_id, cluster, reason, "a cluster's in-cluster Runner was not registered: {message}");
    let mut body = json!({ "message": message });
    if let Some(reason) = reason {
        body["reason"] = json!(reason);
    }
    match retry_after_seconds.and_then(|seconds| u64::try_from(seconds).ok()) {
        Some(seconds) => {
            body["retryAfterSeconds"] = json!(seconds);
            json_error_with_retry_after(status, body, seconds)
        }
        None => (status, Json(body)).into_response(),
    }
}

impl RunbookServerState {
    /// [`crate::pg_store::PgRunbookStore::register_in_cluster_runner`] where Runners are kept in
    /// memory only: a cluster is known by the Runner that names it, and nobody set it up.
    fn register_in_cluster_runner(&self, asked: &Registration<'_>) -> Result<Registered, Refusal> {
        let cluster = normalize_cluster_identifier(asked.cluster);
        let is_agent_online = self.k8s_ai_agents.read().values().any(|agent| {
            agent.project_id == asked.project_id
                && normalize_cluster_identifier(&agent.cluster_identifier) == cluster
                && is_ai_agent_online(agent.last_alive, agent.connection_status, asked.now)
        });
        if is_agent_online {
            return Err(Refusal::ai_agent_online(asked.cluster));
        }
        let known = self
            .runners
            .read()
            .values()
            .find(|runner| {
                runner.project_id == Some(asked.project_id)
                    && runner.is_kubernetes_agent
                    && runner
                        .cluster_identifier
                        .as_deref()
                        .is_some_and(|named| normalize_cluster_identifier(named) == cluster)
            })
            .cloned();
        let (id, version, posture, binding) = match known {
            Some(runner) => {
                let known = KnownRunner {
                    id: runner.id,
                    name: runner_name(asked.cluster),
                    key: Some(runner.key),
                    host_info: runner.host_info,
                    last_alive: runner.last_alive,
                    status: runner.connection_status,
                };
                if known.admits(asked)? != Admission::SameKey {
                    let holdings = Holdings {
                        runs_runbooks: runner.capabilities.can_run_runbooks,
                        ..Holdings::default()
                    };
                    if let Some(refusal) = holdings.refusal(&known.name, asked.cluster) {
                        return Err(refusal);
                    }
                }
                let posture = known.posture_now(asked);
                (known.id, runner.version, posture, Binding::Already)
            }
            None => (Uuid::new_v4(), None, asked.posture.clone(), Binding::First),
        };
        let runner_key = generate_webhook_secret_key();
        self.upsert_runner(RegisteredRunner {
            id,
            project_id: Some(asked.project_id),
            key: runner_key.clone(),
            is_global_runner: false,
            is_kubernetes_agent: true,
            cluster_identifier: Some(asked.cluster.to_string()),
            capabilities: RunnerCapabilitySet {
                can_run_runbooks: false,
                can_run_code_fix_tasks: false,
                can_run_ai_commands: true,
            },
            version: asked.agent_version.map(ToOwned::to_owned).or(version),
            host_info: json!({ "kubernetes": posture }),
            takes_code_fixes: None,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(asked.now),
            diagnostic_log_lines: Vec::new(),
        });
        Ok(Registered {
            runner_id: id,
            runner_key,
            cluster_id: deterministic_cluster_uuid(asked.project_id, asked.cluster),
            binding,
        })
    }
}
