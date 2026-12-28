//! `KubernetesClusterAiAccessAPI` and `ResourceAiAccessAPI` handlers for `/status`, `/test`,
//! and `/reset-agent` (`#16545`, `#16548`).

use super::ai_access_status::{
    build_k8s_ai_access_status_mem, build_k8s_ai_access_status_pg,
    build_resource_ai_access_status_mem, build_resource_ai_access_status_pg,
    invalidate_k8s_agent_auth_cache, invalidate_resource_agent_auth_cache,
    notify_runner_job_pending, K8sResolvedTarget,
};
use super::ai_access_types::{
    assert_ai_resource_product_is_on, cloud_write_path_message, parse_resource_ai_target,
    split_command_argv, AiResourceKind, AI_ACCESS_ADMIN_PERMISSIONS,
};
use super::ai_agent_reset::ResetAgent;
use super::rbac::{
    assert_caller_may_read_row, assert_caller_may_update_row, holds_unblocked_admin_permission,
};
use super::{assert_server_product_is_on, auth_person_request, check_dynamic_model_permission};
use crate::state::{CoreDomainState, ResourceAiAgentRecord};
use crate::{parse_uuid, DomainError};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LockLease;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::DatabaseRequestType;
use ou_model_hooks::resource_ai_access::agent_keys::AccountAgentKeys;
use ou_model_hooks::resource_ai_access::last_command::{self, CommandPlace, EndedCommand};
use ou_model_hooks::resource_ai_access::AiResourceType;
use ou_resource_policy::cloud_catalog::{
    read_cloud_write_path, without_cloud_write_path, CloudWritePath,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

const K8S_TEST_STEP_PREFIX: &str = "ai-access-test-";
const RESOURCE_TEST_STEP_PREFIX: &str = "resource-ai-access-test-";
const K8S_TEST_COMMANDS: &[&str] = &["kubectl version", "kubectl auth can-i --list"];
const MAX_TESTS_PER_TARGET_PER_MINUTE: i64 = 3;
const MAX_TESTS_PER_TARGET_PER_HOUR: i64 = 30;
const MAX_TESTS_PER_USER_PER_MINUTE: i64 = 6;
const ACCESS_TEST_MAX_DURATION_SECS: u64 = 240;
const ACCESS_TEST_CLAIM_TIMEOUT_MS: i64 = 60_000;
const ACCESS_TEST_CMD_TIMEOUT_MS: i32 = 30_000;
const ACCESS_TEST_USER_LOCK_TTL_SECS: u64 = 30;
const ACCESS_TEST_POLL_INITIAL_MS: u64 = 40;
const ACCESS_TEST_POLL_MAX_MS: u64 = 300;
const MAX_TEST_OUTPUT_CHARS: usize = 40_000;

enum TargetReservation {
    Atomic { key: String, token: String },
    Lock(LockLease),
}

async fn acquire_target_reservation(
    state: &CoreDomainState,
    key: &str,
    already_running_msg: &str,
) -> Result<TargetReservation, DomainError> {
    let ttl = StdDuration::from_secs(ACCESS_TEST_MAX_DURATION_SECS);
    if let Some(ac) = state.atomic_cache.as_deref() {
        let token = Uuid::new_v4().to_string();
        let reserved = ac
            .set_if_absent(key, token.clone(), ttl)
            .await
            .map_err(|err| {
                tracing::error!(key, error = %err, "failed reserving AI access test slot");
                DomainError::ServiceUnavailable(
                    "The AI access test could not start right now. Try again in a moment."
                        .to_string(),
                )
            })?;
        if !reserved {
            return Err(DomainError::TooManyRequests(
                already_running_msg.to_string(),
            ));
        }
        return Ok(TargetReservation::Atomic {
            key: key.to_string(),
            token,
        });
    }
    let lease = state
        .monitor_locks
        .acquire(key, ttl)
        .await
        .map_err(|err| {
            tracing::error!(key, error = %err, "failed acquiring AI access test lock");
            DomainError::ServiceUnavailable(
                "The AI access test could not start right now. Try again in a moment.".to_string(),
            )
        })?
        .ok_or_else(|| DomainError::TooManyRequests(already_running_msg.to_string()))?;
    Ok(TargetReservation::Lock(lease))
}

async fn release_target_reservation(state: &CoreDomainState, reservation: TargetReservation) {
    match reservation {
        TargetReservation::Atomic { key, token } => {
            if let Some(ac) = state.atomic_cache.as_deref() {
                if let Err(err) = ac.delete_if_value(&key, &token).await {
                    tracing::warn!(key, error = %err, "failed releasing AI access test reservation");
                }
            }
        }
        TargetReservation::Lock(lease) => {
            if let Err(err) = state.monitor_locks.release(&lease).await {
                tracing::warn!(key = %lease.key, error = %err, "failed releasing AI access test lock");
            }
        }
    }
}

async fn acquire_user_test_lock(
    state: &CoreDomainState,
    namespace: &str,
    user_id: &str,
) -> Result<LockLease, DomainError> {
    let key = format!("{namespace}:{user_id}");
    let ttl = StdDuration::from_secs(ACCESS_TEST_USER_LOCK_TTL_SECS);
    for attempt in 0..30 {
        match state.monitor_locks.acquire(&key, ttl).await {
            Ok(Some(lease)) => return Ok(lease),
            Ok(None) => {
                if attempt == 29 {
                    return Err(DomainError::TooManyRequests(
                        "Another AI access test of yours is starting right now. Try again in a moment."
                            .to_string(),
                    ));
                }
                tokio::time::sleep(StdDuration::from_millis(50)).await;
            }
            Err(err) => {
                tracing::error!(key, error = %err, "failed taking user AI access test lock");
                return Err(DomainError::TooManyRequests(
                    "Another AI access test of yours is starting right now. Try again in a moment."
                        .to_string(),
                ));
            }
        }
    }
    Err(DomainError::TooManyRequests(
        "Another AI access test of yours is starting right now. Try again in a moment.".to_string(),
    ))
}

fn truncate_output(raw: &str) -> String {
    if raw.chars().count() <= MAX_TEST_OUTPUT_CHARS {
        return raw.to_string();
    }
    raw.chars().take(MAX_TEST_OUTPUT_CHARS).collect()
}

struct TestCommandOutcome {
    command: String,
    succeeded: bool,
    exit_code: Option<i32>,
    output: String,
    error_message: Option<String>,
}

/// How the job of a test's command ended.
struct EndedTest {
    /// `Succeeded`, `Failed`, `TimedOut` or `Cancelled`.
    status: String,
    exit_code: Option<i32>,
    output: String,
    error_message: String,
}

impl EndedTest {
    /// One that was given up on: nothing came back of it.
    fn timed_out(error_message: &str) -> Self {
        Self {
            status: "TimedOut".to_string(),
            exit_code: None,
            output: String::new(),
            error_message: error_message.to_string(),
        }
    }
}

/// The cluster a kubectl test is for.
struct TestedCluster {
    id: Uuid,
    identifier: Option<String>,
}

impl TestedCluster {
    /// What a kubectl job carries (`RunnerJobService.enqueueAiKubectlCommand`). The cluster's
    /// agent, or the Runner in it, runs the words in `args`, and only for the cluster it is in.
    fn kubectl_payload(&self, command: &str) -> Value {
        let (_, args) = split_command_argv(command);
        json!({
            "args": args,
            "displayCommand": command,
            "tier": "Read",
            "kubernetesClusterId": self.id,
            "clusterIdentifier": self.identifier,
        })
    }
}

enum EnqueueTarget {
    K8sAiAgent {
        cluster: TestedCluster,
        agent_id: Uuid,
    },
    K8sLegacyRunner {
        cluster: TestedCluster,
        runner_id: Uuid,
    },
    ResourceAiAgent {
        kind: AiResourceKind,
        resource_id: Uuid,
        resource_identifier: String,
        agent_id: Uuid,
    },
}

impl EnqueueTarget {
    /// Where its commands run; none for a kind of resource that has no AI agent page.
    fn place(&self) -> Option<CommandPlace> {
        match self {
            Self::K8sAiAgent { cluster, .. } | Self::K8sLegacyRunner { cluster, .. } => {
                Some(CommandPlace::Cluster(cluster.id))
            }
            Self::ResourceAiAgent {
                kind, resource_id, ..
            } => AiResourceType::from_name(kind.as_str())
                .map(|kind| CommandPlace::Resource(kind, *resource_id)),
        }
    }
}

/// Enqueues a real `RunnerJob` row, wakes the target agent, polls until terminal completion (or
/// claim/execution timeout), records what it says of the access on the AI agent page, and returns
/// the structured command outcome.
async fn enqueue_and_wait_test_job(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: Uuid,
    target: &EnqueueTarget,
    command: &str,
    step_id: &str,
) -> Result<TestCommandOutcome, DomainError> {
    enqueue_and_wait_test_job_with_timeouts(
        state,
        pool,
        project_id,
        target,
        command,
        step_id,
        ACCESS_TEST_CLAIM_TIMEOUT_MS,
        ACCESS_TEST_CMD_TIMEOUT_MS,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn enqueue_and_wait_test_job_with_timeouts(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: Uuid,
    target: &EnqueueTarget,
    command: &str,
    step_id: &str,
    claim_timeout_ms: i64,
    cmd_timeout_ms: i32,
) -> Result<TestCommandOutcome, DomainError> {
    let job_id = Uuid::new_v4();
    let now = Utc::now();
    let claim_deadline = now + Duration::milliseconds(claim_timeout_ms);

    let (
        step_type,
        payload,
        k8s_cluster_id,
        target_agent_id,
        target_k8s_agent_id,
        target_resource_agent_id,
        res_type_str,
        res_id,
        wake_scope,
    ) = match target {
        EnqueueTarget::K8sAiAgent { cluster, agent_id } => (
            "Kubectl",
            cluster.kubectl_payload(command),
            Some(cluster.id),
            None,
            Some(*agent_id),
            None,
            None,
            None,
            format!("k8s-agent:{agent_id}"),
        ),
        EnqueueTarget::K8sLegacyRunner { cluster, runner_id } => (
            "Kubectl",
            cluster.kubectl_payload(command),
            Some(cluster.id),
            Some(*runner_id),
            None,
            None,
            None,
            None,
            format!("runner:{runner_id}"),
        ),
        EnqueueTarget::ResourceAiAgent {
            kind,
            resource_id,
            resource_identifier,
            agent_id,
        } => {
            let (program, args) = split_command_argv(command);
            (
                "ResourceCommand",
                json!({
                    "resourceType": kind.as_str(),
                    "resourceId": resource_id.to_string(),
                    "resourceIdentifier": resource_identifier,
                    "program": program,
                    "args": args,
                    "displayCommand": command,
                    "tier": "Read",
                }),
                None,
                None,
                None,
                Some(*agent_id),
                Some(kind.as_str()),
                Some(*resource_id),
                format!("resource-agent:{agent_id}"),
            )
        }
    };

    sqlx::query(
        r#"INSERT INTO "RunnerJob" (
               "_id", "version", "projectId", "origin", "stepId", "stepType",
               "script", "payload", "status", "timeoutInMs", "claimDeadlineAt",
               "runsOnGlobalRunner", "kubernetesClusterId", "targetAgentId",
               "targetKubernetesAiAgentId", "targetResourceAiAgentId",
               "resourceType", "resourceId", "createdByActorType"
           )
           VALUES (
               $1, 1, $2, 'AiInvestigation', $3, $4,
               '', $5, 'Pending', $6, $7,
               FALSE, $8, $9,
               $10, $11,
               $12, $13, 'System'
           )"#,
    )
    .bind(job_id)
    .bind(project_id)
    .bind(step_id)
    .bind(step_type)
    .bind(payload)
    .bind(cmd_timeout_ms)
    .bind(claim_deadline)
    .bind(k8s_cluster_id)
    .bind(target_agent_id)
    .bind(target_k8s_agent_id)
    .bind(target_resource_agent_id)
    .bind(res_type_str)
    .bind(res_id)
    .execute(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Failed enqueuing AI access test job: {e}")))?;

    notify_runner_job_pending(state, &wake_scope).await;

    let hard_deadline =
        Utc::now() + Duration::milliseconds(claim_timeout_ms + i64::from(cmd_timeout_ms));
    let mut poll_ms = ACCESS_TEST_POLL_INITIAL_MS;

    let ended = loop {
        let row = sqlx::query(
            r#"SELECT "status", "exitCode", "output", "errorMessage", "claimedAt"
               FROM "RunnerJob"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(job_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        let Some(row) = row else {
            return Ok(TestCommandOutcome {
                command: command.to_string(),
                succeeded: false,
                exit_code: None,
                output: String::new(),
                error_message: Some("The test job was removed before it finished.".to_string()),
            });
        };

        let status: String = row.try_get("status").unwrap_or_default();
        let exit_code: Option<i32> = row.try_get("exitCode").ok().flatten();
        let output: String = row
            .try_get::<Option<String>, _>("output")
            .ok()
            .flatten()
            .unwrap_or_default();
        let error_message: Option<String> = row
            .try_get::<Option<String>, _>("errorMessage")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());
        let claimed_at: Option<DateTime<Utc>> = row.try_get("claimedAt").ok().flatten();

        let has_succeeded = matches!(status.as_str(), "Completed" | "Succeeded");
        if has_succeeded || matches!(status.as_str(), "Failed" | "TimedOut" | "Cancelled") {
            let error_message = error_message.unwrap_or_else(|| {
                if status == "TimedOut" {
                    "The AI agent did not complete the command in time.".to_string()
                } else if let Some(code) = exit_code {
                    format!("Command exited with status {code}.")
                } else {
                    "The AI agent reported that the command failed.".to_string()
                }
            });
            break EndedTest {
                status: if has_succeeded {
                    "Succeeded".to_string()
                } else {
                    status
                },
                exit_code,
                output,
                error_message,
            };
        }

        let now = Utc::now();
        if status == "Pending" && now >= claim_deadline {
            let msg = "The AI agent did not pick up the test command in time. Nothing was run.";
            let _ = sqlx::query(
                r#"UPDATE "RunnerJob"
                   SET "status" = 'TimedOut', "errorMessage" = $2, "completedAt" = now(), "updatedAt" = now()
                   WHERE "_id" = $1 AND "status" = 'Pending'"#,
            )
            .bind(job_id)
            .bind(msg)
            .execute(pool)
            .await;
            break EndedTest::timed_out(msg);
        }
        if now >= hard_deadline {
            let msg = if claimed_at.is_some() {
                "The AI agent claimed the test command but did not report a result in time; what the command did is unknown."
            } else {
                "The AI agent did not complete the test command in time."
            };
            let _ = sqlx::query(
                r#"UPDATE "RunnerJob"
                   SET "status" = 'TimedOut', "errorMessage" = $2, "completedAt" = now(), "updatedAt" = now()
                   WHERE "_id" = $1 AND "status" NOT IN ('Completed', 'Succeeded', 'Failed', 'TimedOut', 'Cancelled')"#,
            )
            .bind(job_id)
            .bind(msg)
            .execute(pool)
            .await;
            break EndedTest::timed_out(msg);
        }

        tokio::time::sleep(StdDuration::from_millis(poll_ms)).await;
        poll_ms = (poll_ms * 2).min(ACCESS_TEST_POLL_MAX_MS);
    };

    if let Some(place) = target.place() {
        let (program, _) = split_command_argv(command);
        let said = EndedCommand {
            status: &ended.status,
            exit_code: ended.exit_code,
            output: &ended.output,
            error_message: &ended.error_message,
            program: &program,
        };
        last_command::record(pool, project_id, place, &said, &ended.error_message).await;
    }
    let succeeded = ended.status == "Succeeded";
    Ok(TestCommandOutcome {
        command: command.to_string(),
        succeeded,
        exit_code: ended.exit_code.or(succeeded.then_some(0)),
        output: truncate_output(&ended.output),
        error_message: (!succeeded).then_some(ended.error_message),
    })
}

async fn check_k8s_test_rate_limits(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
) -> Result<(), DomainError> {
    let in_flight: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint
           FROM "RunnerJob"
           WHERE "projectId" = $1
             AND "kubernetesClusterId" = $2
             AND "stepId" LIKE 'ai-access-test-%'
             AND "status" IN ('Pending', 'Claimed', 'Running')
             AND "createdAt" > NOW() - INTERVAL '4 minutes'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .fetch_one(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if in_flight > 0 {
        return Err(DomainError::TooManyRequests(
            "An AI access test is already running for this cluster. Wait for it to finish, then run it again."
                .to_string(),
        ));
    }

    let per_min: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint
           FROM "RunnerJob"
           WHERE "projectId" = $1
             AND "kubernetesClusterId" = $2
             AND "stepId" LIKE 'ai-access-test-1-%'
             AND "createdAt" > NOW() - INTERVAL '1 minute'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .fetch_one(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if per_min >= MAX_TESTS_PER_TARGET_PER_MINUTE {
        return Err(DomainError::TooManyRequests(format!(
            "This cluster's AI access was tested {per_min} times in the last minute, which is its limit ({MAX_TESTS_PER_TARGET_PER_MINUTE}). Try again in a minute."
        )));
    }

    let per_hour: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint
           FROM "RunnerJob"
           WHERE "projectId" = $1
             AND "kubernetesClusterId" = $2
             AND "stepId" LIKE 'ai-access-test-1-%'
             AND "createdAt" > NOW() - INTERVAL '1 hour'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .fetch_one(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if per_hour >= MAX_TESTS_PER_TARGET_PER_HOUR {
        return Err(DomainError::TooManyRequests(format!(
            "This cluster's AI access was tested {per_hour} times in the last hour, which is its limit ({MAX_TESTS_PER_TARGET_PER_HOUR}). Try again later."
        )));
    }
    Ok(())
}

async fn check_resource_test_rate_limits(
    pool: &PgPool,
    project_id: Uuid,
    kind: AiResourceKind,
    resource_id: Uuid,
) -> Result<(), DomainError> {
    let in_flight: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint
           FROM "RunnerJob"
           WHERE "projectId" = $1
             AND "resourceType" = $2
             AND "resourceId" = $3
             AND "stepId" LIKE 'resource-ai-access-test-%'
             AND "status" IN ('Pending', 'Claimed', 'Running')
             AND "createdAt" > NOW() - INTERVAL '4 minutes'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(kind.as_str())
    .bind(resource_id)
    .fetch_one(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if in_flight > 0 {
        return Err(DomainError::TooManyRequests(format!(
            "An AI access test is already running for this {}. Wait for it to finish, then run it again.",
            kind.sentence_name()
        )));
    }

    let per_min: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint
           FROM "RunnerJob"
           WHERE "projectId" = $1
             AND "resourceType" = $2
             AND "resourceId" = $3
             AND "stepId" LIKE 'resource-ai-access-test-1-%'
             AND "createdAt" > NOW() - INTERVAL '1 minute'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(kind.as_str())
    .bind(resource_id)
    .fetch_one(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if per_min >= MAX_TESTS_PER_TARGET_PER_MINUTE {
        return Err(DomainError::TooManyRequests(format!(
            "This {}'s AI access was tested {per_min} times in the last minute, which is its limit ({MAX_TESTS_PER_TARGET_PER_MINUTE}). Try again in a minute.",
            kind.sentence_name()
        )));
    }

    let per_hour: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint
           FROM "RunnerJob"
           WHERE "projectId" = $1
             AND "resourceType" = $2
             AND "resourceId" = $3
             AND "stepId" LIKE 'resource-ai-access-test-1-%'
             AND "createdAt" > NOW() - INTERVAL '1 hour'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(kind.as_str())
    .bind(resource_id)
    .fetch_one(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if per_hour >= MAX_TESTS_PER_TARGET_PER_HOUR {
        return Err(DomainError::TooManyRequests(format!(
            "This {}'s AI access was tested {per_hour} times in the last hour, which is its limit ({MAX_TESTS_PER_TARGET_PER_HOUR}). Try again later.",
            kind.sentence_name()
        )));
    }
    Ok(())
}

async fn check_user_test_rate_limit(
    pool: &PgPool,
    project_id: Uuid,
    step_prefix: &str,
    user_id: &str,
) -> Result<(), DomainError> {
    let pattern = format!("{step_prefix}1-{user_id}%");
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint
           FROM "RunnerJob"
           WHERE "projectId" = $1
             AND "stepId" LIKE $2
             AND "createdAt" > NOW() - INTERVAL '1 minute'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(pattern)
    .fetch_one(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if count >= MAX_TESTS_PER_USER_PER_MINUTE {
        return Err(DomainError::TooManyRequests(format!(
            "You ran {count} AI access tests in the last minute, which is the limit ({MAX_TESTS_PER_USER_PER_MINUTE}). Try again in a minute."
        )));
    }
    Ok(())
}

/// `POST /kubernetes-cluster/ai-access/status`
pub(super) async fn k8s_ai_access_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "clusterId is required.",
    )?;
    assert_caller_may_read_row(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found (or you do not have access to it).",
    )
    .await?;

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(&cluster_id)
            .map_err(|_| DomainError::BadData("Invalid clusterId.".to_string()))?;
        let status = build_k8s_ai_access_status_pg(pool, &state.config, pid, cid)
            .await?
            .ok_or_else(|| DomainError::NotFound("Kubernetes cluster not found.".to_string()))?;
        return Ok(Json(status.json));
    }

    Ok(Json(
        build_k8s_ai_access_status_mem(&state, &project_id, &cluster_id).await?,
    ))
}

/// `POST /kubernetes-cluster/ai-access/test`
pub(super) async fn k8s_ai_access_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_server_product_is_on(&state, ProductKey::Kubernetes).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "clusterId is required.",
    )?;
    assert_caller_may_update_row(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found (or you do not have access to it).",
        "You need permission to edit this Kubernetes cluster to run its AI access test.",
    )
    .await?;

    let Some(pool) = state.store.pg_pool() else {
        let status = build_k8s_ai_access_status_mem(&state, &project_id, &cluster_id).await?;
        let raw_results = state
            .cloud_client
            .run_ai_access_test(&project_id, "kubernetes-cluster", &cluster_id)
            .await?;
        let results: Vec<Value> = raw_results
            .into_iter()
            .map(|r| {
                let succeeded = r.get("succeeded").and_then(Value::as_bool).unwrap_or(
                    r.get("reachable").and_then(Value::as_bool).unwrap_or(true),
                );
                json!({
                    "command": r.get("command").and_then(Value::as_str).unwrap_or("kubectl version"),
                    "succeeded": succeeded,
                    "exitCode": if succeeded { json!(0) } else { Value::Null },
                    "output": r.get("output").and_then(Value::as_str).unwrap_or(""),
                    "errorMessage": r.get("errorMessage").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        let ok = !results.is_empty()
            && results
                .iter()
                .all(|r| r.get("succeeded").and_then(Value::as_bool) == Some(true));
        return Ok(Json(json!({
            "ok": ok,
            "message": if ok {
                format!("OneUptime AI can run kubectl on \"{cluster_id}\" through the Kubernetes AI agent.")
            } else {
                "kubectl could not run successfully — see the command output below.".to_string()
            },
            "results": results,
            "status": status,
        })));
    };

    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let cid = Uuid::parse_str(&cluster_id)
        .map_err(|_| DomainError::BadData("Invalid clusterId.".to_string()))?;
    let user_id = props.user_id.as_deref().unwrap_or("unknown");

    let reservation_key = format!("kubernetes-ai-access-test:{cid}");
    let reservation = acquire_target_reservation(
        &state,
        &reservation_key,
        "An AI access test is already running for this cluster. Wait for it to finish, then run it again.",
    )
    .await?;

    let outcome = run_k8s_access_test_reserved(&state, pool, pid, cid, user_id).await;
    release_target_reservation(&state, reservation).await;
    Ok(Json(outcome?))
}

async fn run_k8s_access_test_reserved(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    user_id: &str,
) -> Result<Value, DomainError> {
    check_k8s_test_rate_limits(pool, project_id, cluster_id).await?;
    let status = build_k8s_ai_access_status_pg(pool, &state.config, project_id, cluster_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("Kubernetes cluster not found.".to_string()))?;

    let cluster = TestedCluster {
        id: cluster_id,
        identifier: status.cluster_identifier.clone(),
    };
    let (enqueue_target, target_label) = match (&status.transport_gap, &status.target) {
        (Some((title, next)), _) => {
            return Ok(json!({
                "ok": false,
                "message": format!("{title}. {next}"),
                "results": [],
                "status": status.json,
            }));
        }
        (
            None,
            K8sResolvedTarget::AiAgent {
                id,
                is_online: true,
            },
        ) => (
            EnqueueTarget::K8sAiAgent {
                cluster,
                agent_id: *id,
            },
            "the Kubernetes AI agent".to_string(),
        ),
        (
            None,
            K8sResolvedTarget::LegacyRunner {
                id,
                name,
                is_online: true,
            },
        ) => (
            EnqueueTarget::K8sLegacyRunner {
                cluster,
                runner_id: *id,
            },
            format!("Runner \"{name}\""),
        ),
        _ => {
            return Ok(json!({
                "ok": false,
                "message": "Nothing can reach this cluster yet: install the Kubernetes AI agent.",
                "results": [],
                "status": status.json,
            }));
        }
    };

    let mut results = Vec::with_capacity(K8S_TEST_COMMANDS.len());
    let mut all_succeeded = true;

    for (idx, cmd) in K8S_TEST_COMMANDS.iter().enumerate() {
        let step_id = format!("{K8S_TEST_STEP_PREFIX}{}-{user_id}", idx + 1);
        let cmd_outcome = if idx == 0 {
            let lease =
                acquire_user_test_lock(state, "kubernetes-ai-access-test-user", user_id).await?;
            let res =
                match check_user_test_rate_limit(pool, project_id, K8S_TEST_STEP_PREFIX, user_id)
                    .await
                {
                    Ok(()) => {
                        enqueue_and_wait_test_job(
                            state,
                            pool,
                            project_id,
                            &enqueue_target,
                            cmd,
                            &step_id,
                        )
                        .await
                    }
                    Err(e) => Err(e),
                };
            let _ = state.monitor_locks.release(&lease).await;
            res?
        } else {
            enqueue_and_wait_test_job(state, pool, project_id, &enqueue_target, cmd, &step_id)
                .await?
        };

        all_succeeded = all_succeeded && cmd_outcome.succeeded;
        results.push(json!({
            "command": cmd_outcome.command,
            "succeeded": cmd_outcome.succeeded,
            "exitCode": cmd_outcome.exit_code,
            "output": cmd_outcome.output,
            "errorMessage": cmd_outcome.error_message,
        }));
        if !cmd_outcome.succeeded {
            break;
        }
    }

    let refreshed = build_k8s_ai_access_status_pg(pool, &state.config, project_id, cluster_id)
        .await?
        .map(|s| s.json)
        .unwrap_or(status.json);

    let message = if all_succeeded {
        format!(
            "OneUptime AI can run kubectl on \"{}\" through {target_label}.",
            status.cluster_name
        )
    } else {
        "kubectl could not run successfully — see the command output below.".to_string()
    };

    Ok(json!({
        "ok": all_succeeded,
        "message": message,
        "results": results,
        "status": refreshed,
    }))
}

/// `POST /kubernetes-cluster/ai-access/reset-agent`
pub(super) async fn k8s_ai_access_reset_agent(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_server_product_is_on(&state, ProductKey::Kubernetes).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "clusterId is required.",
    )?;
    if !holds_unblocked_admin_permission(&props, &project_id, AI_ACCESS_ADMIN_PERMISSIONS) {
        return Err(DomainError::NotAuthorized(
            "Only Project Owners, Project Admins, or roles with Edit Auto Remediation Rule can reset the Kubernetes AI agent."
                .to_string(),
        ));
    }
    assert_caller_may_update_row(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found (or you do not have access to it).",
        "You need permission to edit this Kubernetes cluster to reset its Kubernetes AI agent.",
    )
    .await?;

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(&cluster_id)
            .map_err(|_| DomainError::BadData("Invalid clusterId.".to_string()))?;
        let agent_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "KubernetesAiAgent"
               WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST, "updatedAt" DESC
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(cid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        let Some(agent_id) = agent_id else {
            return Err(DomainError::BadData(
                "This cluster has no Kubernetes AI agent to reset.".to_string(),
            ));
        };

        sqlx::query(
            r#"UPDATE "KubernetesAiAgent"
               SET "keyHash" = NULL,
                   "connectionStatus" = 'disconnected',
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(agent_id)
        .bind(pid)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        invalidate_k8s_agent_auth_cache(&state, &agent_id.to_string()).await;

        let reset = ResetAgent {
            agent_id,
            kind: None,
            resource_id: cid,
            project_id: pid,
        };
        reset.tell(&state, pool, &props).await;

        let status = build_k8s_ai_access_status_pg(pool, &state.config, pid, cid)
            .await?
            .map(|s| s.json);
        let mut resp = Map::new();
        resp.insert("ok".to_string(), json!(true));
        resp.insert(
            "message".to_string(),
            json!(
                "The Kubernetes AI agent was reset. It reconnects on its own within a few minutes."
            ),
        );
        if let Some(st) = status {
            resp.insert("status".to_string(), st);
        }
        return Ok(Json(Value::Object(resp)));
    }

    let mut agent = state
        .store
        .get_resource_ai_agent(&project_id, "kubernetes-cluster", &cluster_id)
        .await?
        .ok_or_else(|| {
            DomainError::BadData("This cluster has no Kubernetes AI agent to reset.".to_string())
        })?;
    agent.connected = false;
    agent.agent_key_hash = None;
    agent.agent_key_hint = None;
    agent.reset_count = agent.reset_count.saturating_add(1);
    state.store.upsert_resource_ai_agent(agent).await?;
    invalidate_k8s_agent_auth_cache(&state, &cluster_id).await;
    let status = build_k8s_ai_access_status_mem(&state, &project_id, &cluster_id).await?;
    Ok(Json(json!({
        "ok": true,
        "message": "The Kubernetes AI agent was reset. It reconnects on its own within a few minutes.",
        "status": status,
    })))
}

/// `POST /resource-ai-access/status`
pub(super) async fn resource_ai_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    let (kind, resource_id) = parse_resource_ai_target(&payload)?;
    assert_caller_may_read_row(
        &state,
        kind.table_name(),
        &resource_id,
        &project_id,
        &props,
        &format!(
            "{} not found (or you do not have access to it).",
            kind.display_name()
        ),
    )
    .await?;

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let rid = Uuid::parse_str(&resource_id)
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
        let status =
            build_resource_ai_access_status_pg(pool, kind, pid, rid, state.config.billing_enabled)
                .await?
                .ok_or_else(|| {
                    DomainError::NotFound(format!(
                        "{} not found (or you do not have access to it).",
                        kind.display_name()
                    ))
                })?;
        return Ok(Json(status.json));
    }

    Ok(Json(
        build_resource_ai_access_status_mem(&state, kind, &project_id, &resource_id).await?,
    ))
}

/// `POST /resource-ai-access/test`
pub(super) async fn resource_ai_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_ai_resource_product_is_on(&state, &payload).await?;
    let (kind, resource_id) = parse_resource_ai_target(&payload)?;
    assert_caller_may_update_row(
        &state,
        kind.table_name(),
        &resource_id,
        &project_id,
        &props,
        &format!(
            "{} not found (or you do not have access to it).",
            kind.display_name()
        ),
        &format!(
            "You need permission to edit this {} to run its AI access test.",
            kind.sentence_name()
        ),
    )
    .await?;

    let Some(pool) = state.store.pg_pool() else {
        check_dynamic_model_permission(kind.table_name(), &props, DatabaseRequestType::Update)?;
        let status =
            build_resource_ai_access_status_mem(&state, kind, &project_id, &resource_id).await?;
        let raw_results = state
            .cloud_client
            .run_ai_access_test(&project_id, kind.as_str(), &resource_id)
            .await?;
        let default_cmd = kind.test_commands().first().copied().unwrap_or("check");
        let results: Vec<Value> = raw_results
            .into_iter()
            .map(|r| {
                let succeeded = r
                    .get("succeeded")
                    .and_then(Value::as_bool)
                    .unwrap_or(r.get("reachable").and_then(Value::as_bool).unwrap_or(true));
                json!({
                    "command": r.get("command").and_then(Value::as_str).unwrap_or(default_cmd),
                    "succeeded": succeeded,
                    "exitCode": if succeeded { json!(0) } else { Value::Null },
                    "output": r.get("output").and_then(Value::as_str).unwrap_or(""),
                    "errorMessage": r.get("errorMessage").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        let ok = !results.is_empty()
            && results
                .iter()
                .all(|r| r.get("succeeded").and_then(Value::as_bool) == Some(true));
        return Ok(Json(json!({
            "ok": ok,
            "message": if ok {
                format!("OneUptime AI can run commands on \"{resource_id}\" through the {}.", kind.agent_display_name())
            } else {
                format!("The {} could not run the test commands successfully — see the command output below.", kind.agent_display_name())
            },
            "results": results,
            "status": status,
        })));
    };

    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let rid = Uuid::parse_str(&resource_id)
        .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
    let user_id = props.user_id.as_deref().unwrap_or("unknown");

    let reservation_key = format!("resource-ai-access-test:{}:{rid}", kind.as_str());
    let reservation = acquire_target_reservation(
        &state,
        &reservation_key,
        &format!(
            "An AI access test is already running for this {}. Wait for it to finish, then run it again.",
            kind.sentence_name()
        ),
    )
    .await?;

    let outcome = run_resource_access_test_reserved(&state, pool, pid, kind, rid, user_id).await;
    release_target_reservation(&state, reservation).await;
    Ok(Json(outcome?))
}

async fn run_resource_access_test_reserved(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: Uuid,
    kind: AiResourceKind,
    resource_id: Uuid,
    user_id: &str,
) -> Result<Value, DomainError> {
    check_resource_test_rate_limits(pool, project_id, kind, resource_id).await?;
    let status = build_resource_ai_access_status_pg(
        pool,
        kind,
        project_id,
        resource_id,
        state.config.billing_enabled,
    )
    .await?
    .ok_or_else(|| {
        DomainError::NotFound(format!(
            "{} not found (or you do not have access to it).",
            kind.display_name()
        ))
    })?;

    let agent_name = kind.agent_display_name();
    let Some(agent_id) = status.online_agent_id else {
        let msg = match &status.transport_gap {
            Some((title, next)) => format!("{title}. {next}"),
            None => format!(
                "Nothing can reach this {} yet: install the {agent_name}.",
                kind.sentence_name()
            ),
        };
        return Ok(json!({
            "ok": false,
            "message": msg,
            "results": [],
            "status": status.json,
        }));
    };
    if let Some((title, next)) = &status.transport_gap {
        return Ok(json!({
            "ok": false,
            "message": format!("{title}. {next}"),
            "results": [],
            "status": status.json,
        }));
    }

    let enqueue_target = EnqueueTarget::ResourceAiAgent {
        kind,
        resource_id,
        resource_identifier: status.resource_identifier.clone(),
        agent_id,
    };

    let commands = kind.test_commands();
    let is_cloud = kind.is_cloud_account();
    let mut results = Vec::with_capacity(commands.len());
    let mut all_succeeded = true;
    let mut write_path: Option<CloudWritePath> = None;

    for (idx, cmd) in commands.iter().enumerate() {
        let step_id = format!("{RESOURCE_TEST_STEP_PREFIX}{}-{user_id}", idx + 1);
        let cmd_outcome = if idx == 0 {
            let lease =
                acquire_user_test_lock(state, "resource-ai-access-test-user", user_id).await?;
            let res = match check_user_test_rate_limit(
                pool,
                project_id,
                RESOURCE_TEST_STEP_PREFIX,
                user_id,
            )
            .await
            {
                Ok(()) => {
                    enqueue_and_wait_test_job(
                        state,
                        pool,
                        project_id,
                        &enqueue_target,
                        cmd,
                        &step_id,
                    )
                    .await
                }
                Err(e) => Err(e),
            };
            let _ = state.monitor_locks.release(&lease).await;
            res?
        } else {
            enqueue_and_wait_test_job(state, pool, project_id, &enqueue_target, cmd, &step_id)
                .await?
        };

        all_succeeded = all_succeeded && cmd_outcome.succeeded;

        // The first line of `cloud whoami` is for the server: whether a change could run as the
        // agent is set up.
        let output = if is_cloud {
            write_path = write_path.or_else(|| read_cloud_write_path(&cmd_outcome.output));
            without_cloud_write_path(&cmd_outcome.output)
        } else {
            cmd_outcome.output.as_str()
        };

        results.push(json!({
            "command": cmd_outcome.command,
            "succeeded": cmd_outcome.succeeded,
            "exitCode": cmd_outcome.exit_code,
            "output": output,
            "errorMessage": cmd_outcome.error_message,
        }));
        if !cmd_outcome.succeeded {
            break;
        }
    }

    let refreshed = build_resource_ai_access_status_pg(
        pool,
        kind,
        project_id,
        resource_id,
        state.config.billing_enabled,
    )
    .await?
    .map(|s| s.json)
    .unwrap_or(status.json);

    let write_path_problem = write_path
        .filter(|_| all_succeeded)
        .and_then(|path| path.problem);
    let message = if let Some(problem) = write_path_problem {
        cloud_write_path_message(kind, problem, agent_name)
    } else if all_succeeded {
        format!(
            "OneUptime AI can run commands on \"{}\" through the {agent_name}.",
            status.resource_name
        )
    } else {
        format!("The {agent_name} could not run the test commands successfully — see the command output below.")
    };

    let mut out = Map::new();
    out.insert("ok".to_string(), json!(all_succeeded));
    out.insert("message".to_string(), json!(message));
    out.insert("results".to_string(), Value::Array(results));
    out.insert("status".to_string(), refreshed);
    if let Some(problem) = write_path_problem {
        out.insert("writePathProblem".to_string(), json!(problem.as_str()));
    }
    Ok(Value::Object(out))
}

/// `POST /resource-ai-access/reset-agent`
pub(super) async fn resource_ai_reset_agent(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_ai_resource_product_is_on(&state, &payload).await?;
    let (kind, resource_id) = parse_resource_ai_target(&payload)?;
    if !holds_unblocked_admin_permission(&props, &project_id, AI_ACCESS_ADMIN_PERMISSIONS) {
        return Err(DomainError::NotAuthorized(format!(
            "Only Project Owners, Project Admins, or roles with Edit Auto Remediation Rule can reset the {}.",
            kind.agent_display_name()
        )));
    }
    assert_caller_may_update_row(
        &state,
        kind.table_name(),
        &resource_id,
        &project_id,
        &props,
        &format!(
            "{} not found (or you do not have access to it).",
            kind.display_name()
        ),
        &format!(
            "You need permission to edit this {} to reset its {}.",
            kind.sentence_name(),
            kind.agent_display_name()
        ),
    )
    .await?;

    let reset_message = if kind.is_cloud_account() {
        format!(
            "The {} was reset, and its key no longer works. Run its setup command again to connect it: Change on this page shows it, with a new key.",
            kind.agent_display_name()
        )
    } else {
        format!(
            "The {} was reset. It reconnects on its own within a few minutes.",
            kind.agent_display_name()
        )
    };

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let rid = Uuid::parse_str(&resource_id)
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
        let norm_type = kind.as_str().to_ascii_lowercase();

        let agent_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "ResourceAiAgent"
               WHERE "projectId" = $1
                 AND "resourceId" = $2
                 AND LOWER(REPLACE(REPLACE("resourceType", '-', ''), '_', '')) = $3
                 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST, "updatedAt" DESC
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(rid)
        .bind(&norm_type)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        let Some(agent_id) = agent_id else {
            return Err(DomainError::BadData(format!(
                "This {} has no {} to reset.",
                kind.sentence_name(),
                kind.agent_display_name()
            )));
        };

        let mut tx = pool
            .begin()
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        // The account's keys first and both at once, as a registration takes them: one on its way
        // meanwhile finds its key revoked, or is ended by this.
        if kind.is_cloud_account() {
            sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAgentKeys" = $3,
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .bind(AccountAgentKeys::revoked(Utc::now()).to_stored())
            .execute(&mut *tx)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        }
        sqlx::query(
            r#"UPDATE "ResourceAiAgent"
               SET "keyHash" = NULL,
                   "connectionStatus" = 'disconnected',
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(agent_id)
        .bind(pid)
        .execute(&mut *tx)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
        tx.commit()
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;

        invalidate_resource_agent_auth_cache(&state, &agent_id.to_string()).await;

        let reset = ResetAgent {
            agent_id,
            kind: Some(kind),
            resource_id: rid,
            project_id: pid,
        };
        reset.tell(&state, pool, &props).await;

        let status =
            build_resource_ai_access_status_pg(pool, kind, pid, rid, state.config.billing_enabled)
                .await?
                .map(|s| s.json);
        let mut resp = Map::new();
        resp.insert("ok".to_string(), json!(true));
        resp.insert("message".to_string(), json!(reset_message));
        if let Some(st) = status {
            resp.insert("status".to_string(), st);
        }
        return Ok(Json(Value::Object(resp)));
    }

    let mut agent = state
        .store
        .get_resource_ai_agent(&project_id, kind.as_str(), &resource_id)
        .await?
        .unwrap_or(ResourceAiAgentRecord {
            project_id: project_id.clone(),
            resource_type: kind.as_str().to_string(),
            resource_id: resource_id.clone(),
            connected: false,
            agent_key_hash: None,
            agent_key_hint: None,
            reset_count: 0,
        });
    agent.connected = false;
    agent.agent_key_hash = None;
    agent.agent_key_hint = None;
    agent.reset_count = agent.reset_count.saturating_add(1);
    state.store.upsert_resource_ai_agent(agent).await?;
    invalidate_resource_agent_auth_cache(&state, &resource_id).await;
    let status =
        build_resource_ai_access_status_mem(&state, kind, &project_id, &resource_id).await?;
    Ok(Json(json!({
        "ok": true,
        "message": reset_message,
        "status": status,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::InMemoryCoreStore;
    use crate::CoreDomainConfig;
    use async_trait::async_trait;
    use ou_base_api::InMemoryAuthResolver;
    use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError};
    use parking_lot::Mutex;
    use std::collections::HashMap as StdHashMap;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[derive(Default)]
    struct TestAtomicCache {
        entries: Mutex<StdHashMap<String, String>>,
        fail_set: bool,
    }

    #[async_trait]
    impl CacheBackend for TestAtomicCache {
        async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
            Ok(self.entries.lock().get(key).cloned())
        }

        async fn set(&self, key: &str, value: String, _ttl: StdDuration) -> Result<(), CacheError> {
            self.entries.lock().insert(key.to_string(), value);
            Ok(())
        }

        async fn delete(&self, key: &str) -> Result<(), CacheError> {
            self.entries.lock().remove(key);
            Ok(())
        }
    }

    #[async_trait]
    impl AtomicCacheBackend for TestAtomicCache {
        async fn set_if_absent(
            &self,
            key: &str,
            value: String,
            _ttl: StdDuration,
        ) -> Result<bool, CacheError> {
            if self.fail_set {
                return Err(CacheError::Backend("atomic cache down".to_string()));
            }
            let mut map = self.entries.lock();
            if map.contains_key(key) {
                return Ok(false);
            }
            map.insert(key.to_string(), value);
            Ok(true)
        }

        async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
            Ok(self.entries.lock().remove(key))
        }

        async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
            let mut map = self.entries.lock();
            if map.get(key).map(String::as_str) == Some(expected) {
                map.remove(key);
                return Ok(true);
            }
            Ok(false)
        }
    }

    fn base_state() -> CoreDomainState {
        CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::new(InMemoryAuthResolver::new("ai-access-unit-secret")),
            Arc::new(InMemoryCoreStore::new()),
        )
    }

    #[tokio::test]
    async fn acquire_target_reservation_covers_atomic_cache_and_monitor_locks_fallback(
    ) -> TestResult {
        // 1. Atomic cache path: acquire, contend -> 429, release, re-acquire
        let cache = Arc::new(TestAtomicCache::default());
        let state_atomic = base_state().with_atomic_cache(cache);
        let first = acquire_target_reservation(&state_atomic, "ai-test:target-1", "busy").await?;
        let second = acquire_target_reservation(&state_atomic, "ai-test:target-1", "busy").await;
        assert!(matches!(second, Err(DomainError::TooManyRequests(ref m)) if m == "busy"));
        release_target_reservation(&state_atomic, first).await;
        let third = acquire_target_reservation(&state_atomic, "ai-test:target-1", "busy").await?;
        release_target_reservation(&state_atomic, third).await;

        // 2. Atomic cache backend error -> 503 ServiceUnavailable
        let failing = Arc::new(TestAtomicCache {
            entries: Mutex::new(StdHashMap::new()),
            fail_set: true,
        });
        let state_fail = base_state().with_atomic_cache(failing);
        let err = acquire_target_reservation(&state_fail, "ai-test:target-2", "busy").await;
        assert!(matches!(err, Err(DomainError::ServiceUnavailable(_))));

        // 3. Fallback without atomic cache -> monitor_locks lease acquire/contend/release
        let state_lock = base_state();
        let lease = acquire_target_reservation(&state_lock, "ai-test:target-3", "busy").await?;
        let contended = acquire_target_reservation(&state_lock, "ai-test:target-3", "busy").await;
        assert!(matches!(contended, Err(DomainError::TooManyRequests(ref m)) if m == "busy"));
        release_target_reservation(&state_lock, lease).await;
        let reacquired =
            acquire_target_reservation(&state_lock, "ai-test:target-3", "busy").await?;
        release_target_reservation(&state_lock, reacquired).await;
        Ok(())
    }

    #[tokio::test]
    async fn enqueue_and_wait_test_job_handles_claim_and_hard_execution_timeouts_pg() -> TestResult
    {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let cluster_id = Uuid::new_v4();
        let agent_id = Uuid::new_v4();
        let sfx = pid.simple().to_string();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'AiTimeout', $2, 1)"#,
        )
        .bind(pid)
        .bind(format!("at-{sfx}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "KubernetesCluster" ("_id", "projectId", "name", "slug", "clusterIdentifier", "version")
               VALUES ($1, $2, 'c1', $3, 'c1-id', 1)"#,
        )
        .bind(cluster_id)
        .bind(pid)
        .bind(format!("kc-{sfx}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "KubernetesAiAgent" ("_id", "projectId", "kubernetesClusterId", "connectionStatus", "keyHash", "version")
               VALUES ($1, $2, $3, 'connected', 'sha256:k', 1)"#,
        )
        .bind(agent_id)
        .bind(pid)
        .bind(cluster_id)
        .execute(&pool)
        .await?;

        let state = base_state();
        let target = EnqueueTarget::K8sAiAgent {
            cluster: TestedCluster {
                id: cluster_id,
                identifier: Some("c1-id".to_string()),
            },
            agent_id,
        };

        // 1. Unclaimed Pending job hits claim_deadline -> TimedOut ("Nothing was run.")
        let step_claim = format!("ai-access-test-claim-{sfx}");
        let claim_out = enqueue_and_wait_test_job_with_timeouts(
            &state,
            &pool,
            pid,
            &target,
            "kubectl version",
            &step_claim,
            10,
            200,
        )
        .await?;
        assert!(!claim_out.succeeded);
        assert!(claim_out
            .error_message
            .as_deref()
            .is_some_and(|m| m.contains("Nothing was run")));
        let claim_status: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "RunnerJob" WHERE "projectId" = $1 AND "stepId" = $2"#,
        )
        .bind(pid)
        .bind(&step_claim)
        .fetch_one(&pool)
        .await?;
        assert_eq!(claim_status, "TimedOut");

        // 2. Claimed Running job hits hard_deadline -> TimedOut ("what the command did is unknown")
        let step_hard = format!("ai-access-test-hard-{sfx}");
        let pool_bg = pool.clone();
        let step_hard_bg = step_hard.clone();
        let claimer = tokio::spawn(async move {
            for _ in 0..40 {
                let res = sqlx::query(
                    r#"UPDATE "RunnerJob"
                       SET "status" = 'Running', "claimedAt" = now()
                       WHERE "projectId" = $1 AND "stepId" = $2 AND "status" = 'Pending'"#,
                )
                .bind(pid)
                .bind(&step_hard_bg)
                .execute(&pool_bg)
                .await;
                if res.is_ok_and(|r| r.rows_affected() > 0) {
                    break;
                }
                tokio::time::sleep(StdDuration::from_millis(5)).await;
            }
        });
        let hard_out = enqueue_and_wait_test_job_with_timeouts(
            &state,
            &pool,
            pid,
            &target,
            "kubectl version",
            &step_hard,
            200,
            50,
        )
        .await?;
        let _ = claimer.await;
        assert!(!hard_out.succeeded);
        assert!(hard_out
            .error_message
            .as_deref()
            .is_some_and(|m| m.contains("what the command did is unknown")));
        let hard_status: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "RunnerJob" WHERE "projectId" = $1 AND "stepId" = $2"#,
        )
        .bind(pid)
        .bind(&step_hard)
        .fetch_one(&pool)
        .await?;
        assert_eq!(hard_status, "TimedOut");

        Ok(())
    }
}
