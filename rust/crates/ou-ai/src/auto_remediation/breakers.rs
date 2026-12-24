//! Per-cluster, per-resource, and per-rule hourly auto-execution circuit breakers, active-round
//! holds, and PostgreSQL advisory locks for serializing target slot reservations (Node's
//! `AutoRemediationRuleEngineService.{getClusterBreakerState, findRoundHoldingCluster,
//! getResourceBreakerState, findRoundHoldingResource, getRuleBreakerState}`).

use std::collections::HashSet;
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use ou_jobs::lock::SharedLock;
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, PgPool, Postgres, Row};
use uuid::Uuid;

use crate::remediation::MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR;

use super::resource_type::AiResourceType;
use super::suggestion::Subject;

/// Step id prefix for inline auto-executed commands (`INLINE_COMMAND_STEP_ID_PREFIX`).
pub const INLINE_COMMAND_STEP_ID_PREFIX: &str = "ai-command-";
/// Step id prefix for human-approved commands (`APPROVED_COMMAND_STEP_ID_PREFIX`).
pub const APPROVED_COMMAND_STEP_ID_PREFIX: &str = "ai-approved-";
/// Lookback window for detecting active holds via forward jobs (`HELD_ROUND_LOOKBACK_HOURS`).
const HELD_ROUND_LOOKBACK_HOURS: i64 = 4;
/// How long a slot another change is being handed over in is waited for
/// (`CLUSTER_BREAKER_LOCK_ACQUIRE_TIMEOUT_MS`).
const SLOT_WAIT: StdDuration = StdDuration::from_secs(20);
/// Maximum automatic remediation rounds per cluster per subject.
pub const MAX_CLUSTER_REMEDIATION_ROUNDS: u32 = 2;
/// Maximum automatic remediation rounds per resource per subject.
pub const MAX_RESOURCE_REMEDIATION_ROUNDS: u32 = 2;

/// Identifies the asking round so it never counts against itself or loses to a newer round.
#[derive(Debug, Clone, Copy)]
pub struct RoundReference {
    /// Suggestion `_id`.
    pub suggestion_id: Uuid,
    /// When the suggestion row was created.
    pub created_at: DateTime<Utc>,
}

/// Hourly breaker status for a cluster, resource, or rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BreakerState {
    /// Distinct unattended executions in the last hour.
    pub auto_executed_in_window: u64,
    /// Whether another unattended execution is allowed this hour.
    pub has_headroom: bool,
}

/// Another AI round currently holding a cluster or resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetRoundHold {
    /// Holding suggestion `_id`.
    pub suggestion_id: Uuid,
    /// Holding suggestion status (`Planning`, `AutoExecuted`, `Approved`).
    pub status: String,
    /// Snapshot name of the holding round, if any.
    pub rule_name_snapshot: Option<String>,
    /// Why the round holds the target.
    pub reason: String,
}

impl TargetRoundHold {
    /// Human-readable description for feed and tool messages.
    pub fn describe(&self) -> String {
        let label = self
            .rule_name_snapshot
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("another AI remediation round");
        format!("\"{label}\" ({})", self.reason)
    }
}

/// Returns true when `candidate` was created before `asking` (tie-broken by UUID), or when
/// `asking` is `None`.
fn is_round_ordered_before(
    candidate_id: Uuid,
    candidate_created_at: DateTime<Utc>,
    asking: Option<RoundReference>,
) -> bool {
    let Some(asking) = asking else {
        return true;
    };
    if candidate_id == asking.suggestion_id {
        return false;
    }
    candidate_created_at < asking.created_at
        || (candidate_created_at == asking.created_at && candidate_id < asking.suggestion_id)
}

/// Hourly breaker state for a Kubernetes cluster (`getClusterBreakerState`).
pub async fn get_cluster_breaker_state(
    pool: &PgPool,
    project_id: Option<Uuid>,
    cluster_id: Uuid,
    for_round: Option<RoundReference>,
) -> Result<BreakerState, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    get_cluster_breaker_state_conn(&mut conn, project_id, cluster_id, for_round).await
}

/// Same as [`get_cluster_breaker_state`] on an existing connection (e.g. in the target's slot).
pub async fn get_cluster_breaker_state_conn(
    conn: &mut PgConnection,
    project_id: Option<Uuid>,
    cluster_id: Uuid,
    for_round: Option<RoundReference>,
) -> Result<BreakerState, sqlx::Error> {
    let since = Utc::now() - Duration::hours(1);

    let in_flight = sqlx::query(
        r#"SELECT "_id", "createdAt"
             FROM "AutoRemediationSuggestion"
            WHERE ($1::uuid IS NULL OR "projectId" = $1)
              AND "kubernetesClusterId" = $2
              AND "suggestionType" = 'CommandPlan'
              AND "status" = 'Planning'
              AND "executionMode" = 'FullAuto'
              AND "createdAt" > $3
              AND "deletedAt" IS NULL
            LIMIT 200"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(since)
    .fetch_all(&mut *conn)
    .await?;

    let settled_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
             FROM "AutoRemediationSuggestion"
            WHERE "kubernetesClusterId" = $1
              AND "suggestionType" = 'CommandPlan'
              AND "status" = 'AutoExecuted'
              AND "createdAt" > $2
              AND "deletedAt" IS NULL"#,
    )
    .bind(cluster_id)
    .bind(since)
    .fetch_one(&mut *conn)
    .await?;

    let inline_jobs = sqlx::query(
        r#"SELECT "_id", "autoRemediationSuggestionId"
             FROM "RunnerJob"
            WHERE ($1::uuid IS NULL OR "projectId" = $1)
              AND "kubernetesClusterId" = $2
              AND "origin" = 'AiRemediation'
              AND "stepId" LIKE 'ai-command-%'
              AND "createdAt" > $3
              AND "deletedAt" IS NULL
            LIMIT 200"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(since)
    .fetch_all(&mut *conn)
    .await?;

    let mut unattended_runs: HashSet<Uuid> = HashSet::new();
    for job in inline_jobs {
        let suggestion_id: Option<Uuid> = job.try_get("autoRemediationSuggestionId")?;
        let job_id: Uuid = job.try_get("_id")?;
        unattended_runs.insert(suggestion_id.unwrap_or(job_id));
    }
    for row in in_flight {
        let id: Uuid = row.try_get("_id")?;
        let created_at: DateTime<Utc> = row.try_get("createdAt")?;
        if is_round_ordered_before(id, created_at, for_round) {
            unattended_runs.insert(id);
        }
    }
    if let Some(self_ref) = for_round {
        unattended_runs.remove(&self_ref.suggestion_id);
    }

    let auto_executed_in_window = u64::try_from(settled_count)
        .unwrap_or(0)
        .max(unattended_runs.len() as u64);
    let limit = u64::try_from(MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR).unwrap_or(3);
    Ok(BreakerState {
        auto_executed_in_window,
        has_headroom: auto_executed_in_window < limit,
    })
}

/// Hourly breaker state for an infrastructure resource (`getResourceBreakerState`).
pub async fn get_resource_breaker_state(
    pool: &PgPool,
    project_id: Option<Uuid>,
    resource_type: AiResourceType,
    resource_id: Uuid,
    for_round: Option<RoundReference>,
) -> Result<BreakerState, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    get_resource_breaker_state_conn(&mut conn, project_id, resource_type, resource_id, for_round)
        .await
}

/// Same as [`get_resource_breaker_state`] on an existing connection.
pub async fn get_resource_breaker_state_conn(
    conn: &mut PgConnection,
    project_id: Option<Uuid>,
    resource_type: AiResourceType,
    resource_id: Uuid,
    for_round: Option<RoundReference>,
) -> Result<BreakerState, sqlx::Error> {
    let since = Utc::now() - Duration::hours(1);

    let in_flight = sqlx::query(
        r#"SELECT "_id", "createdAt"
             FROM "AutoRemediationSuggestion"
            WHERE ($1::uuid IS NULL OR "projectId" = $1)
              AND "resourceType" = $2
              AND "resourceId" = $3
              AND "suggestionType" = 'CommandPlan'
              AND "status" = 'Planning'
              AND "executionMode" = 'FullAuto'
              AND "createdAt" > $4
              AND "deletedAt" IS NULL
            LIMIT 200"#,
    )
    .bind(project_id)
    .bind(resource_type.as_str())
    .bind(resource_id)
    .bind(since)
    .fetch_all(&mut *conn)
    .await?;

    let settled_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
             FROM "AutoRemediationSuggestion"
            WHERE "resourceType" = $1
              AND "resourceId" = $2
              AND "suggestionType" = 'CommandPlan'
              AND "status" = 'AutoExecuted'
              AND "createdAt" > $3
              AND "deletedAt" IS NULL"#,
    )
    .bind(resource_type.as_str())
    .bind(resource_id)
    .bind(since)
    .fetch_one(&mut *conn)
    .await?;

    let inline_jobs = sqlx::query(
        r#"SELECT "_id", "autoRemediationSuggestionId"
             FROM "RunnerJob"
            WHERE ($1::uuid IS NULL OR "projectId" = $1)
              AND "resourceType" = $2
              AND "resourceId" = $3
              AND "origin" = 'AiRemediation'
              AND "stepId" LIKE 'ai-command-%'
              AND "createdAt" > $4
              AND "deletedAt" IS NULL
            LIMIT 200"#,
    )
    .bind(project_id)
    .bind(resource_type.as_str())
    .bind(resource_id)
    .bind(since)
    .fetch_all(&mut *conn)
    .await?;

    let mut unattended_runs: HashSet<Uuid> = HashSet::new();
    for job in inline_jobs {
        let suggestion_id: Option<Uuid> = job.try_get("autoRemediationSuggestionId")?;
        let job_id: Uuid = job.try_get("_id")?;
        unattended_runs.insert(suggestion_id.unwrap_or(job_id));
    }
    for row in in_flight {
        let id: Uuid = row.try_get("_id")?;
        let created_at: DateTime<Utc> = row.try_get("createdAt")?;
        if is_round_ordered_before(id, created_at, for_round) {
            unattended_runs.insert(id);
        }
    }
    if let Some(self_ref) = for_round {
        unattended_runs.remove(&self_ref.suggestion_id);
    }

    let auto_executed_in_window = u64::try_from(settled_count)
        .unwrap_or(0)
        .max(unattended_runs.len() as u64);
    let limit = u64::try_from(MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR).unwrap_or(3);
    Ok(BreakerState {
        auto_executed_in_window,
        has_headroom: auto_executed_in_window < limit,
    })
}

/// Hourly breaker state for an `AutoRemediationRule`.
pub async fn get_rule_breaker_state(
    pool: &PgPool,
    rule_id: Uuid,
) -> Result<BreakerState, sqlx::Error> {
    let since = Utc::now() - Duration::hours(1);
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
             FROM "AutoRemediationSuggestion"
            WHERE "autoRemediationRuleId" = $1
              AND "status" = 'AutoExecuted'
              AND "createdAt" > $2
              AND "deletedAt" IS NULL"#,
    )
    .bind(rule_id)
    .bind(since)
    .fetch_one(pool)
    .await?;
    let auto_executed_in_window = u64::try_from(count).unwrap_or(0);
    let limit = u64::try_from(MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR).unwrap_or(3);
    Ok(BreakerState {
        auto_executed_in_window,
        has_headroom: auto_executed_in_window < limit,
    })
}

struct HoldCandidateRow {
    id: Uuid,
    status: String,
    execution_mode: String,
    verification_status: Option<String>,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    rule_name_snapshot: Option<String>,
    created_at: DateTime<Utc>,
}

fn evaluate_hold_candidate(
    row: &HoldCandidateRow,
    has_changed_target: bool,
    any_order: bool,
    for_round: Option<RoundReference>,
    subject: Option<Subject>,
) -> Option<TargetRoundHold> {
    if for_round.is_some_and(|self_ref| self_ref.suggestion_id == row.id) {
        return None;
    }

    if row.status == "Planning" {
        let same_subject = subject.is_some_and(|subj| match subj {
            Subject::Incident(id) => row.incident_id == Some(id),
            Subject::Alert(id) => row.alert_id == Some(id),
        });
        if same_subject {
            return Some(TargetRoundHold {
                suggestion_id: row.id,
                status: row.status.clone(),
                rule_name_snapshot: row.rule_name_snapshot.clone(),
                reason: "already composing a fix for this signal".to_string(),
            });
        }
        if has_changed_target {
            return Some(TargetRoundHold {
                suggestion_id: row.id,
                status: row.status.clone(),
                rule_name_snapshot: row.rule_name_snapshot.clone(),
                reason: "already running a change on this target".to_string(),
            });
        }
        if row.execution_mode == "FullAuto"
            && (any_order || is_round_ordered_before(row.id, row.created_at, for_round))
        {
            return Some(TargetRoundHold {
                suggestion_id: row.id,
                status: row.status.clone(),
                rule_name_snapshot: row.rule_name_snapshot.clone(),
                reason: "already running an unattended fix round".to_string(),
            });
        }
        return None;
    }

    if matches!(row.status.as_str(), "AutoExecuted" | "Approved")
        && row.verification_status.as_deref() == Some("Pending")
    {
        return Some(TargetRoundHold {
            suggestion_id: row.id,
            status: row.status.clone(),
            rule_name_snapshot: row.rule_name_snapshot.clone(),
            reason: "waiting for verification of an applied fix".to_string(),
        });
    }

    None
}

/// Finds another active AI round holding `cluster_id` right now (`findRoundHoldingCluster`).
pub async fn find_round_holding_cluster(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    for_round: Option<RoundReference>,
    subject: Option<Subject>,
    any_order: bool,
) -> Result<Option<TargetRoundHold>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    find_round_holding_cluster_conn(
        &mut conn, project_id, cluster_id, for_round, subject, any_order,
    )
    .await
}

/// Same as [`find_round_holding_cluster`] on an existing connection.
pub async fn find_round_holding_cluster_conn(
    conn: &mut PgConnection,
    project_id: Uuid,
    cluster_id: Uuid,
    for_round: Option<RoundReference>,
    subject: Option<Subject>,
    any_order: bool,
) -> Result<Option<TargetRoundHold>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "status", "executionMode", "verificationStatus",
                  "incidentId", "alertId", "ruleNameSnapshot", "createdAt"
             FROM "AutoRemediationSuggestion"
            WHERE "projectId" = $1
              AND "kubernetesClusterId" = $2
              AND "suggestionType" = 'CommandPlan'
              AND "status" IN ('Planning', 'AutoExecuted', 'Approved')
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            LIMIT 100"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .fetch_all(&mut *conn)
    .await?;

    let mut seen: HashSet<Uuid> = HashSet::new();
    if let Some(self_ref) = for_round {
        seen.insert(self_ref.suggestion_id);
    }

    for row in rows {
        let candidate = read_hold_candidate(&row)?;
        seen.insert(candidate.id);
        if let Some(hold) =
            evaluate_hold_candidate(&candidate, false, any_order, for_round, subject)
        {
            return Ok(Some(hold));
        }
    }

    // Also check any rule-driven run that already ran a forward kubectl job on this cluster.
    let since = Utc::now() - Duration::hours(HELD_ROUND_LOOKBACK_HOURS);
    let job_suggestion_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "autoRemediationSuggestionId"
             FROM "RunnerJob"
            WHERE "projectId" = $1
              AND "kubernetesClusterId" = $2
              AND "origin" = 'AiRemediation'
              AND "autoRemediationSuggestionId" IS NOT NULL
              AND ("stepId" LIKE 'ai-command-%' OR "stepId" LIKE 'ai-approved-%')
              AND "createdAt" > $3
              AND "deletedAt" IS NULL
            LIMIT 100"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(since)
    .fetch_all(&mut *conn)
    .await?;

    let extra: Vec<Uuid> = job_suggestion_ids
        .into_iter()
        .filter(|id| !seen.contains(id))
        .collect();
    if extra.is_empty() {
        return Ok(None);
    }

    let extra_rows = sqlx::query(
        r#"SELECT "_id", "status", "executionMode", "verificationStatus",
                  "incidentId", "alertId", "ruleNameSnapshot", "createdAt"
             FROM "AutoRemediationSuggestion"
            WHERE "projectId" = $1
              AND "_id" = ANY($2)
              AND "suggestionType" = 'CommandPlan'
              AND "status" IN ('Planning', 'AutoExecuted', 'Approved')
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC"#,
    )
    .bind(project_id)
    .bind(&extra)
    .fetch_all(&mut *conn)
    .await?;

    for row in extra_rows {
        let candidate = read_hold_candidate(&row)?;
        if let Some(hold) = evaluate_hold_candidate(&candidate, true, any_order, for_round, subject)
        {
            return Ok(Some(hold));
        }
    }

    Ok(None)
}

/// Finds another active AI round holding `(resource_type, resource_id)` right now
/// (`findRoundHoldingResource`).
pub async fn find_round_holding_resource(
    pool: &PgPool,
    project_id: Uuid,
    resource_type: AiResourceType,
    resource_id: Uuid,
    for_round: Option<RoundReference>,
    subject: Option<Subject>,
    any_order: bool,
) -> Result<Option<TargetRoundHold>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    find_round_holding_resource_conn(
        &mut conn,
        project_id,
        resource_type,
        resource_id,
        for_round,
        subject,
        any_order,
    )
    .await
}

/// Same as [`find_round_holding_resource`] on an existing connection.
pub async fn find_round_holding_resource_conn(
    conn: &mut PgConnection,
    project_id: Uuid,
    resource_type: AiResourceType,
    resource_id: Uuid,
    for_round: Option<RoundReference>,
    subject: Option<Subject>,
    any_order: bool,
) -> Result<Option<TargetRoundHold>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "status", "executionMode", "verificationStatus",
                  "incidentId", "alertId", "ruleNameSnapshot", "createdAt"
             FROM "AutoRemediationSuggestion"
            WHERE "projectId" = $1
              AND "resourceType" = $2
              AND "resourceId" = $3
              AND "suggestionType" = 'CommandPlan'
              AND "status" IN ('Planning', 'AutoExecuted', 'Approved')
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            LIMIT 100"#,
    )
    .bind(project_id)
    .bind(resource_type.as_str())
    .bind(resource_id)
    .fetch_all(&mut *conn)
    .await?;

    let mut seen: HashSet<Uuid> = HashSet::new();
    if let Some(self_ref) = for_round {
        seen.insert(self_ref.suggestion_id);
    }

    for row in rows {
        let candidate = read_hold_candidate(&row)?;
        seen.insert(candidate.id);
        if let Some(hold) =
            evaluate_hold_candidate(&candidate, false, any_order, for_round, subject)
        {
            return Ok(Some(hold));
        }
    }

    let since = Utc::now() - Duration::hours(HELD_ROUND_LOOKBACK_HOURS);
    let job_suggestion_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "autoRemediationSuggestionId"
             FROM "RunnerJob"
            WHERE "projectId" = $1
              AND "resourceType" = $2
              AND "resourceId" = $3
              AND "origin" = 'AiRemediation'
              AND "autoRemediationSuggestionId" IS NOT NULL
              AND ("stepId" LIKE 'ai-command-%' OR "stepId" LIKE 'ai-approved-%')
              AND "createdAt" > $4
              AND "deletedAt" IS NULL
            LIMIT 100"#,
    )
    .bind(project_id)
    .bind(resource_type.as_str())
    .bind(resource_id)
    .bind(since)
    .fetch_all(&mut *conn)
    .await?;

    let extra: Vec<Uuid> = job_suggestion_ids
        .into_iter()
        .filter(|id| !seen.contains(id))
        .collect();
    if extra.is_empty() {
        return Ok(None);
    }

    let extra_rows = sqlx::query(
        r#"SELECT "_id", "status", "executionMode", "verificationStatus",
                  "incidentId", "alertId", "ruleNameSnapshot", "createdAt"
             FROM "AutoRemediationSuggestion"
            WHERE "projectId" = $1
              AND "_id" = ANY($2)
              AND "suggestionType" = 'CommandPlan'
              AND "status" IN ('Planning', 'AutoExecuted', 'Approved')
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC"#,
    )
    .bind(project_id)
    .bind(&extra)
    .fetch_all(&mut *conn)
    .await?;

    for row in extra_rows {
        let candidate = read_hold_candidate(&row)?;
        if let Some(hold) = evaluate_hold_candidate(&candidate, true, any_order, for_round, subject)
        {
            return Ok(Some(hold));
        }
    }

    Ok(None)
}

fn read_hold_candidate(row: &sqlx::postgres::PgRow) -> Result<HoldCandidateRow, sqlx::Error> {
    Ok(HoldCandidateRow {
        id: row.try_get("_id")?,
        status: row.try_get("status")?,
        execution_mode: row.try_get("executionMode")?,
        verification_status: row.try_get("verificationStatus")?,
        incident_id: row.try_get("incidentId")?,
        alert_id: row.try_get("alertId")?,
        rule_name_snapshot: row.try_get("ruleNameSnapshot")?,
        created_at: row.try_get("createdAt")?,
    })
}

/// The one slot in which a cluster's or a resource's unattended fixes are counted and handed over,
/// and a connection for what is read and written in it.
pub struct TargetSlotLock {
    lock: SharedLock,
    conn: PoolConnection<Postgres>,
}

impl std::fmt::Debug for TargetSlotLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TargetSlotLock")
            .field("lock", &self.lock)
            .finish_non_exhaustive()
    }
}

impl TargetSlotLock {
    /// The slot of `key` in `namespace`, or `None` when others held it for [`SLOT_WAIT`].
    pub async fn acquire(
        pool: &PgPool,
        namespace: &str,
        key: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        Self::acquire_within(pool, namespace, key, SLOT_WAIT).await
    }

    async fn acquire_within(
        pool: &PgPool,
        namespace: &str,
        key: &str,
        wait: StdDuration,
    ) -> Result<Option<Self>, sqlx::Error> {
        let name = format!("{namespace}:{key}");
        let Some(lock) = SharedLock::wait_for(pool, &name, wait).await? else {
            return Ok(None);
        };
        let conn = pool.acquire().await?;
        Ok(Some(Self { lock, conn }))
    }

    /// The connection for what is read and written in the slot.
    pub fn conn_mut(&mut self) -> &mut PgConnection {
        &mut self.conn
    }

    /// Lets the next one in.
    pub async fn release(self) {
        self.lock.release().await;
    }
}

#[cfg(test)]
#[path = "breakers_tests.rs"]
mod coverage_tests;
