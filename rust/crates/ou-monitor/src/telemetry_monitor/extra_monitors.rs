//! Server monitor ingest/online-status, incoming email ingest, and probe status monitors.

use super::*;
use crate::criteria::{check_on, stored_id};
use crate::criteria_types::{is_metric_backed_monitor_type, monitor_type};
use crate::evaluation_summary::OnCallPageTiming;
use crate::evaluator::{
    refusals, Evaluation, EvaluationError, NotEvaluatedRecord, PgMonitorEvaluator,
};
use crate::evidence_redaction::strip_agent_credentials;
use crate::heartbeat_state::{HeartbeatArrivalKind, MonitorHeartbeatState};
use crate::incoming_jobs::settle;
use crate::infra_scoping::{
    default_metric_lookback_seconds, extract_lookback_seconds_with_default, metric_config_for_step,
    DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS, DEFAULT_LLM_LOOKBACK_SECONDS,
    DEFAULT_LOGS_LOOKBACK_SECONDS, DEFAULT_PROFILES_LOOKBACK_SECONDS,
    DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS, DEFAULT_TRACES_LOOKBACK_SECONDS,
    MAX_LLM_LOOKBACK_SECONDS,
};
use crate::ingest_jobs::{IngestError, IngestJob};
use crate::monitor_keys::{MonitorKeyColumn, MonitorKeys, PresentedKey};
use crate::probe_behind::ProbeBehind;
use crate::probe_store::{ACTIVE_SUBSCRIPTION_STATUSES, CONNECTED};
use crate::records::criteria_of_steps;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fred::interfaces::{ClientLike, KeysInterface, LuaInterface};
use fred::types::{Expiration, SetOptions};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_config::EnvSource;
use ou_db_pg::PlanType;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::queues::QueueName;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Key prefix matching Node's `QueueWorkflow.WORKFLOW_QUOTA_KEY_PREFIX` and
/// `ou-workflow/src/run_queue.rs::WORKFLOW_QUOTA_KEY_PREFIX`.
const WORKFLOW_QUOTA_KEY_PREFIX: &str = "oneuptime:workflow:quota:30d:";
const DEFAULT_WORKFLOW_QUOTA_CACHE_TTL_SECONDS: u64 = 300;
const WORKFLOW_QUOTA_CACHE_TTL_ENV: &str = "WORKFLOW_QUOTA_CACHE_TTL_SECONDS";
const SUBSCRIPTION_UNPAID_REFUSAL: &str = "Workflow cannot run because subscription is unpaid.";
const INCREMENT_IF_EXISTS_LUA: &str =
    "if redis.call('EXISTS', KEYS[1]) == 1 then return redis.call('INCR', KEYS[1]) end return -1";

/// Subscription plan mapping (`SUBSCRIPTION_PLAN_*`) used by incoming-email workflow
/// quota enforcement (`SubscriptionPlan.from_env`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowSubscriptionPlan {
    pub name: String,
    pub monthly_plan_id: String,
    pub yearly_plan_id: String,
}

impl WorkflowSubscriptionPlan {
    fn from_env<I: IntoIterator<Item = (String, String)>>(vars: I) -> Vec<Self> {
        let mut plans: Vec<(i64, Self)> = vars
            .into_iter()
            .filter(|(name, _)| name.starts_with("SUBSCRIPTION_PLAN_"))
            .map(|(_, value)| {
                let parts: Vec<&str> = value.split(',').collect();
                let part = |at: usize| parts.get(at).copied().unwrap_or_default().to_string();
                let order = part(5).trim().parse::<i64>().unwrap_or_default();
                (
                    order,
                    Self {
                        name: part(0),
                        monthly_plan_id: part(1),
                        yearly_plan_id: part(2),
                    },
                )
            })
            .collect();
        plans.sort_by_key(|(order, _)| *order);
        plans.into_iter().map(|(_, plan)| plan).collect()
    }
}

#[derive(Clone)]
struct WorkflowEmailQuotaCache {
    reader: Arc<dyn CacheBackend>,
    atomic: Arc<dyn AtomicCacheBackend>,
    ttl: Duration,
}

impl std::fmt::Debug for WorkflowEmailQuotaCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkflowEmailQuotaCache")
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

/// How many workflow runs a project on `plan` may execute in any rolling 30-day window
/// (`WorkflowPlan` in `Common/Types/Workflow/WorkflowPlan.ts`).
fn workflow_runs_allowed(plan: PlanType) -> i64 {
    match plan {
        PlanType::Free => 0,
        PlanType::Growth => 500,
        PlanType::Scale => 2000,
        PlanType::Enterprise => 9_999_999,
    }
}

/// `SubscriptionStatusUtil.isSubscriptionActive`: null/empty, or Stripe active/trialing/past_due.
fn is_subscription_active(status: Option<&str>) -> bool {
    match status {
        None | Some("") => true,
        Some(s) => matches!(s, "active" | "trialing" | "past_due"),
    }
}

fn workflow_quota_cache_ttl() -> Duration {
    let env = EnvSource::from_process_env().unwrap_or_default();
    let mut warnings = Vec::new();
    let secs = env.parse_int(
        WORKFLOW_QUOTA_CACHE_TTL_ENV,
        DEFAULT_WORKFLOW_QUOTA_CACHE_TTL_SECONDS as i64,
        Some(0),
        None,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    Duration::from_secs(u64::try_from(secs).unwrap_or(DEFAULT_WORKFLOW_QUOTA_CACHE_TTL_SECONDS))
}

fn workflow_quota_cache_key(project_id: Uuid) -> String {
    format!("{WORKFLOW_QUOTA_KEY_PREFIX}{project_id}")
}

enum WorkflowEmailPlanOutcome {
    Allow { plan: Option<PlanType> },
    Refuse { refusal: String },
    Drop,
}

// ============================================================================
// Server Monitor & Incoming Email Ingest Jobs + CheckOnlineStatus + Probe Status
// ============================================================================

/// Processes queued Server monitor agent reports on `MonitorIngest`.
///
/// Unwraps both single-wrapped (`{ secretKey, serverMonitorResponse: { ... } }`)
/// and double-wrapped (`{ secretKey, serverMonitorResponse: { serverMonitorResponse: { ... } } }`)
/// envelopes, strips agent credentials (`strip_agent_credentials`), stamps
/// `requestReceivedAt`/`timeNow`, and runs evaluation inside
/// [`OnCallPageTiming::run_with_check_received_at`].
#[derive(Debug, Clone)]
pub struct ServerMonitorIngestJob {
    evaluator: PgMonitorEvaluator,
    keys: MonitorKeys,
}

impl ServerMonitorIngestJob {
    /// Creates a Server monitor ingest job processor.
    pub fn new(evaluator: PgMonitorEvaluator, keys: MonitorKeys) -> Self {
        Self { evaluator, keys }
    }
}

#[async_trait]
impl IngestJob for ServerMonitorIngestJob {
    fn job_name(&self) -> &'static str {
        extra_ingest_jobs::SERVER_MONITOR_INGEST
    }

    async fn apply(&self, data: &Value) -> Result<Option<Evaluation>, IngestError> {
        let secret_key = data
            .get("secretKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
        let found = self
            .keys
            .find_monitor(
                MonitorKeyColumn::ServerMonitor,
                secret_key,
                monitor_type::SERVER,
            )
            .await
            .map_err(|e| IngestError::Retry(e.to_string()))?
            .ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
        let now = Utc::now();
        let unwrapped = unwrap_server_monitor_payload(data);
        let mut payload = strip_agent_credentials(&unwrapped);
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "monitorId".to_string(),
                Value::String(found.monitor_id.to_string()),
            );
            obj.insert(
                "projectId".to_string(),
                Value::String(found.project_id.to_string()),
            );
            obj.entry("requestReceivedAt".to_string())
                .or_insert_with(|| Value::String(now.to_rfc3339()));
            obj.entry("timeNow".to_string())
                .or_insert_with(|| Value::String(now.to_rfc3339()));
        }
        if let Some(reason) = found.pause_reason {
            self.evaluator
                .record_not_evaluated(NotEvaluatedRecord {
                    project_id: found.project_id,
                    monitor_id: found.monitor_id,
                    monitor_type: monitor_type::SERVER,
                    keep_response_content: found.keep_response_content,
                    check_payload: &payload,
                    reason,
                    now,
                })
                .await;
            return Ok(None);
        }

        let ingestion_ts = parse_optional_timestamp(
            data.get("ingestionTimestamp")
                .or_else(|| data.get("receivedAt"))
                .or_else(|| payload.get("requestReceivedAt")),
        );

        let presented = PresentedKey {
            column: MonitorKeyColumn::ServerMonitor,
            key: secret_key,
            secrets: self.keys.secrets(),
        };
        let eval_res = OnCallPageTiming::run_with_check_received_at(
            ingestion_ts,
            now,
            self.evaluator
                .evaluate_server_monitor(&payload, Some(presented), now),
        )
        .await;
        settle(eval_res)
    }
}

/// Cron-triggered silent-server sweep executor (`ServerMonitor:CheckOnlineStatus`).
///
/// Queries active `Server` monitors whose `serverMonitorRequestReceivedAt` is null or
/// older than `stale_cutoff_minutes` (default 3 minutes), checks
/// [`MonitorHeartbeatState::get_latest_arrivals`] to avoid false offline transitions
/// while PG heartbeat writes are fenced, filters to monitors whose criteria check
/// `"Is Online"`, and evaluates each through [`PgMonitorEvaluator::evaluate_server_monitor`]
/// with `onlyCheckRequestReceivedAt = true`.
#[derive(Debug, Clone)]
pub struct CheckServerOnlineStatusExecutor {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
    heartbeat_state: Option<MonitorHeartbeatState>,
    stale_cutoff_minutes: i64,
}

impl CheckServerOnlineStatusExecutor {
    /// Creates a `ServerMonitor:CheckOnlineStatus` sweep executor using the default
    /// 3-minute staleness cutoff (`SERVER_MONITOR_STALE_CUTOFF_IN_MINUTES`).
    pub fn new(pool: PgPool, evaluator: PgMonitorEvaluator) -> Self {
        let heartbeat_state = evaluator.heartbeat_state().cloned();
        Self {
            pool,
            evaluator,
            heartbeat_state,
            stale_cutoff_minutes: SERVER_MONITOR_STALE_CUTOFF_IN_MINUTES,
        }
    }

    /// Overrides the heartbeat state consulted for live arrivals.
    pub fn with_heartbeat_state(mut self, state: MonitorHeartbeatState) -> Self {
        self.heartbeat_state = Some(state);
        self
    }

    /// Overrides the staleness cutoff in minutes (minimum 1 minute).
    pub fn with_stale_cutoff_minutes(mut self, minutes: i64) -> Self {
        self.stale_cutoff_minutes = minutes.max(1);
        self
    }

    /// Evaluates up to `limit` silent active `Server` monitors at `now`.
    pub async fn check_due_monitors(
        &self,
        now: DateTime<Utc>,
        limit: i64,
    ) -> Result<usize, EvaluationError> {
        let stale_cutoff = match self.evaluator.receiving_coverage() {
            Some(coverage) => {
                coverage
                    .get_silence_cutoff(self.stale_cutoff_minutes, now)
                    .await
            }
            None => now - ChronoDuration::minutes(self.stale_cutoff_minutes),
        };
        let rows = sqlx::query(
            r#"SELECT m."_id",
                      m."projectId",
                      m."monitorSteps",
                      m."serverMonitorRequestReceivedAt",
                      m."createdAt",
                      m."serverMonitorResponse"
               FROM "Monitor" m
               JOIN "Project" p ON p."_id" = m."projectId"
               WHERE m."monitorType" = $1
                 AND m."deletedAt" IS NULL
                 AND m."isArchived" = false
                 AND m."disableActiveMonitoring" = false
                 AND m."disableActiveMonitoringBecauseOfManualIncident" = false
                 AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (
                     m."serverMonitorRequestReceivedAt" IS NULL
                     OR m."serverMonitorRequestReceivedAt" <= $2
                 )
               ORDER BY m."serverMonitorRequestReceivedAt" ASC NULLS FIRST, m."_id" ASC
               LIMIT $3"#,
        )
        .bind(monitor_type::SERVER)
        .bind(stale_cutoff)
        .bind(limit.max(1))
        .fetch_all(&self.pool)
        .await?;

        struct Candidate {
            monitor_id: Uuid,
            project_id: Uuid,
            row_received_at: Option<DateTime<Utc>>,
            created_at: DateTime<Utc>,
            stored_response: Option<Value>,
        }

        let mut candidates = Vec::new();
        for row in rows {
            let steps: Value = row
                .try_get::<Option<Value>, _>("monitorSteps")?
                .unwrap_or(Value::Null);
            if !should_process_server_monitor(&steps) {
                continue;
            }
            candidates.push(Candidate {
                monitor_id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                row_received_at: row.try_get("serverMonitorRequestReceivedAt")?,
                created_at: row.try_get("createdAt")?,
                stored_response: row.try_get("serverMonitorResponse")?,
            });
        }

        if candidates.is_empty() {
            return Ok(0);
        }

        let candidate_ids: Vec<Uuid> = candidates.iter().map(|c| c.monitor_id).collect();
        let latest_arrivals = match &self.heartbeat_state {
            Some(hb) => {
                hb.get_latest_arrivals(HeartbeatArrivalKind::ServerReport, &candidate_ids)
                    .await
            }
            None => std::collections::HashMap::new(),
        };

        let mut evaluated = 0usize;
        for c in candidates {
            let live_arrival = latest_arrivals.get(&c.monitor_id).copied();
            if live_arrival.is_some_and(|ts| ts > stale_cutoff) {
                // Server reported a fresher heartbeat in cache while PG write was fenced.
                continue;
            }
            let stored_received_at = c
                .stored_response
                .as_ref()
                .and_then(|v| parse_optional_timestamp(v.get("requestReceivedAt")));
            let effective_received_at = live_arrival
                .or(c.row_received_at)
                .or(stored_received_at)
                .unwrap_or(c.created_at);
            let hostname = c
                .stored_response
                .as_ref()
                .and_then(|v| v.get("hostname"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();

            let payload = json!({
                "monitorId": c.monitor_id.to_string(),
                "projectId": c.project_id.to_string(),
                "onlyCheckRequestReceivedAt": true,
                "requestReceivedAt": effective_received_at.to_rfc3339(),
                "hostname": hostname,
                "timeNow": now.to_rfc3339(),
            });

            match self
                .evaluator
                .evaluate_server_monitor(&payload, None, now)
                .await
            {
                Ok(_) => evaluated += 1,
                Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
                Err(err) => {
                    tracing::warn!(
                        monitor_id = %c.monitor_id,
                        error = %err,
                        "ServerMonitor:CheckOnlineStatus evaluation failed"
                    );
                }
            }
        }

        Ok(evaluated)
    }
}

#[async_trait]
impl DomainJobExecutor for CheckServerOnlineStatusExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = self
            .check_due_monitors(Utc::now(), 500)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: count as u64,
            summary: format!(
                "{SERVER_MONITOR_CHECK_ONLINE_STATUS_JOB}: evaluated {count} stale server monitors"
            ),
        })
    }
}

/// Registers [`CheckServerOnlineStatusExecutor`] on `registry` under
/// `"ServerMonitor:CheckOnlineStatus"`.
pub fn register_server_monitor_executor(
    registry: &mut DomainExecutorRegistry,
    executor: Arc<CheckServerOnlineStatusExecutor>,
) {
    registry.register_job(SERVER_MONITOR_CHECK_ONLINE_STATUS_JOB, executor);
}

/// Returns `true` when any criteria on `steps` includes an `"Is Online"` filter
/// (`CheckOnlineStatus.shouldProcessRequest`).
pub fn should_process_server_monitor(steps: &Value) -> bool {
    criteria_of_steps(steps).into_iter().any(|criteria| {
        criteria
            .get("filters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|f| f.get("checkOn").and_then(Value::as_str) == Some(check_on::IS_ONLINE))
    })
}

/// Processes queued Incoming Email monitor reports on `MonitorIngest`.
#[derive(Debug, Clone)]
pub struct IncomingEmailIngestJob {
    evaluator: PgMonitorEvaluator,
    keys: MonitorKeys,
    billing_enabled_override: Option<bool>,
    subscription_plans: Option<Vec<WorkflowSubscriptionPlan>>,
    quota_cache_override: Option<WorkflowEmailQuotaCache>,
}

impl IncomingEmailIngestJob {
    /// Creates an Incoming Email ingest job processor.
    pub fn new(evaluator: PgMonitorEvaluator, keys: MonitorKeys) -> Self {
        Self {
            evaluator,
            keys,
            billing_enabled_override: None,
            subscription_plans: None,
            quota_cache_override: None,
        }
    }

    /// Configures explicit billing enforcement and subscription plans (primarily for tests
    /// or callers that pre-load `SUBSCRIPTION_PLAN_*` outside process environment).
    #[must_use]
    pub fn with_billing_config(
        mut self,
        billing_enabled: bool,
        plans: Vec<WorkflowSubscriptionPlan>,
    ) -> Self {
        self.billing_enabled_override = Some(billing_enabled);
        self.subscription_plans = Some(plans);
        self
    }

    /// Attaches an explicit 30-day workflow quota cache backend and TTL.
    #[must_use]
    pub fn with_workflow_quota_cache(
        mut self,
        reader: Arc<dyn CacheBackend>,
        atomic: Arc<dyn AtomicCacheBackend>,
        ttl: Duration,
    ) -> Self {
        self.quota_cache_override = Some(WorkflowEmailQuotaCache {
            reader,
            atomic,
            ttl,
        });
        self
    }
}

#[async_trait]
impl IngestJob for IncomingEmailIngestJob {
    fn job_name(&self) -> &'static str {
        extra_ingest_jobs::INCOMING_EMAIL_INGEST
    }

    async fn apply(&self, data: &Value) -> Result<Option<Evaluation>, IngestError> {
        // 1. Workflow incoming-email trigger (`workflow-<uuid>@...`, `#14425` Finding 8).
        if let Some(workflow_secret_key) = data
            .get("workflowSecretKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.deliver_workflow_email(workflow_secret_key, data)
                .await?;
            return Ok(None);
        }

        // 2. Custom local-part incoming-email monitor (`<custom>@...`, `#14425` Finding 8).
        let custom_local_part = data
            .get("customLocalPart")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let secret_key = data
            .get("secretKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (found, presented) = if let Some(custom_part) = custom_local_part {
            let found = self
                .keys
                .find_incoming_email_monitor_by_custom_local_part(custom_part)
                .await
                .map_err(|e| IngestError::Retry(e.to_string()))?
                .ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
            (found, None)
        } else if let Some(key) = secret_key {
            let found = self
                .keys
                .find_monitor(
                    MonitorKeyColumn::IncomingEmail,
                    key,
                    monitor_type::INCOMING_EMAIL,
                )
                .await
                .map_err(|e| IngestError::Retry(e.to_string()))?
                .ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
            // Giving a monitor a custom address retires its generated address
            // (`ProcessProbeIngest.ts:991`).
            if self
                .keys
                .has_custom_incoming_email_local_part(found.monitor_id)
                .await
                .map_err(|e| IngestError::Retry(e.to_string()))?
            {
                tracing::debug!(
                    monitor_id = %found.monitor_id,
                    "ignoring email to generated address because monitor uses a custom address"
                );
                return Ok(None);
            }
            (
                found,
                Some(PresentedKey {
                    column: MonitorKeyColumn::IncomingEmail,
                    key,
                    secrets: self.keys.secrets(),
                }),
            )
        } else {
            return Err(IngestError::Dropped(
                refusals::MONITOR_NOT_FOUND.to_string(),
            ));
        };

        let mut payload = data
            .get("incomingEmailMonitorRequest")
            .cloned()
            .unwrap_or_else(|| data.clone());
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "monitorId".to_string(),
                Value::String(found.monitor_id.to_string()),
            );
            obj.insert(
                "projectId".to_string(),
                Value::String(found.project_id.to_string()),
            );
        }
        let now = Utc::now();
        if let Some(reason) = found.pause_reason {
            self.evaluator
                .record_not_evaluated(NotEvaluatedRecord {
                    project_id: found.project_id,
                    monitor_id: found.monitor_id,
                    monitor_type: monitor_type::INCOMING_EMAIL,
                    keep_response_content: found.keep_response_content,
                    check_payload: &payload,
                    reason,
                    now,
                })
                .await;
            return Ok(None);
        }
        let received_at = parse_optional_timestamp(
            data.get("ingestionTimestamp")
                .or_else(|| data.get("receivedAt"))
                .or_else(|| payload.get("receivedAt")),
        );
        let eval_res = OnCallPageTiming::run_with_check_received_at(
            received_at,
            now,
            self.evaluator
                .evaluate_incoming_email(&payload, presented, now),
        )
        .await;
        settle(eval_res)
    }
}

impl IncomingEmailIngestJob {
    async fn count_30d_workflow_runs_pg(&self, project_id: Uuid) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "WorkflowLog"
               WHERE "projectId" = $1
                 AND "createdAt" BETWEEN now() - interval '30 days' AND now()
                 AND "workflowStatus" NOT IN ('Workflow Count Exceeded', 'Not Scheduled')
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(self.evaluator.pool())
        .await
    }

    async fn get_or_count_30d_workflow_runs(&self, project_id: Uuid) -> Result<i64, sqlx::Error> {
        let key = workflow_quota_cache_key(project_id);
        let (override_cache, ttl) = match &self.quota_cache_override {
            Some(c) => (Some((&c.reader, &c.atomic)), c.ttl),
            None => (None, workflow_quota_cache_ttl()),
        };

        if !ttl.is_zero() {
            if let Some((reader, _)) = override_cache {
                if let Ok(Some(raw)) = reader.get(&key).await {
                    if let Ok(parsed) = raw.trim().parse::<i64>() {
                        if parsed >= 0 {
                            return Ok(parsed);
                        }
                    }
                }
            } else if let Some((reader, _)) = self.evaluator.quota_cache_backends() {
                if let Ok(Some(raw)) = reader.get(&key).await {
                    if let Ok(parsed) = raw.trim().parse::<i64>() {
                        if parsed >= 0 {
                            return Ok(parsed);
                        }
                    }
                }
            } else if let Some(valkey) = self.evaluator.valkey_client() {
                if valkey.is_connected() {
                    if let Ok(Some(raw)) = valkey.get::<Option<String>, _>(&key).await {
                        if let Ok(parsed) = raw.trim().parse::<i64>() {
                            if parsed >= 0 {
                                return Ok(parsed);
                            }
                        }
                    }
                }
            }
        }

        let count = self.count_30d_workflow_runs_pg(project_id).await?;

        if !ttl.is_zero() {
            if let Some((_, atomic)) = override_cache {
                let _ = atomic.set_if_absent(&key, count.to_string(), ttl).await;
            } else if let Some((_, atomic)) = self.evaluator.quota_cache_backends() {
                let _ = atomic.set_if_absent(&key, count.to_string(), ttl).await;
            } else if let Some(valkey) = self.evaluator.valkey_client() {
                if valkey.is_connected() {
                    let secs = i64::try_from(ttl.as_secs()).unwrap_or(300).max(1);
                    let _: Result<(), _> = valkey
                        .set(
                            &key,
                            count.to_string(),
                            Some(Expiration::EX(secs)),
                            Some(SetOptions::NX),
                            false,
                        )
                        .await;
                }
            }
        }

        Ok(count)
    }

    async fn increment_workflow_quota_cache(&self, project_id: Uuid) {
        let key = workflow_quota_cache_key(project_id);
        let (override_cache, ttl) = match &self.quota_cache_override {
            Some(c) => (Some(&c.atomic), c.ttl),
            None => (None, workflow_quota_cache_ttl()),
        };
        if ttl.is_zero() {
            return;
        }
        if let Some(atomic) = override_cache {
            let _ = atomic.increment_if_exists(&key).await;
        } else if let Some((_, atomic)) = self.evaluator.quota_cache_backends() {
            let _ = atomic.increment_if_exists(&key).await;
        } else if let Some(valkey) = self.evaluator.valkey_client() {
            if valkey.is_connected() {
                let _: Result<i64, _> = valkey
                    .eval(INCREMENT_IF_EXISTS_LUA, vec![key], Vec::<String>::new())
                    .await;
            }
        }
    }

    async fn check_workflow_plan(
        &self,
        project_id: Uuid,
    ) -> Result<WorkflowEmailPlanOutcome, IngestError> {
        let billing_enabled = self
            .billing_enabled_override
            .unwrap_or_else(|| self.evaluator.is_billing_enabled());
        if !billing_enabled {
            return Ok(WorkflowEmailPlanOutcome::Allow { plan: None });
        }

        let row: Option<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "paymentProviderPlanId", "paymentProviderSubscriptionStatus",
                      "paymentProviderMeteredSubscriptionStatus"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(self.evaluator.pool())
        .await
        .map_err(|e| IngestError::Retry(format!("failed to read project billing plan: {e}")))?;

        let Some((plan_id, sub_status, metered_status)) = row else {
            tracing::debug!(
                project_id = %project_id,
                "project missing while delivering incoming workflow email; ignoring"
            );
            return Ok(WorkflowEmailPlanOutcome::Drop);
        };

        let plan_id = plan_id.unwrap_or_default();
        if plan_id.trim().is_empty() {
            tracing::debug!(
                project_id = %project_id,
                "project has no billing plan configured for workflow email delivery; ignoring"
            );
            return Ok(WorkflowEmailPlanOutcome::Drop);
        }

        let env_plans;
        let plans: &[WorkflowSubscriptionPlan] = match &self.subscription_plans {
            Some(configured) => configured.as_slice(),
            None => {
                env_plans = WorkflowSubscriptionPlan::from_env(std::env::vars());
                env_plans.as_slice()
            }
        };
        let Some(plan) = plans
            .iter()
            .find(|p| p.monthly_plan_id == plan_id || p.yearly_plan_id == plan_id)
            .and_then(|p| PlanType::parse(&p.name))
        else {
            tracing::debug!(
                project_id = %project_id,
                "project plan ID is not recognized for workflow email delivery; ignoring"
            );
            return Ok(WorkflowEmailPlanOutcome::Drop);
        };

        if !is_subscription_active(sub_status.as_deref())
            || !is_subscription_active(metered_status.as_deref())
        {
            return Ok(WorkflowEmailPlanOutcome::Refuse {
                refusal: SUBSCRIPTION_UNPAID_REFUSAL.to_string(),
            });
        }

        let allowed = workflow_runs_allowed(plan);
        if allowed == 0 {
            return Ok(WorkflowEmailPlanOutcome::Refuse {
                refusal: format!(
                    "Workflows do not run on the {} plan. Upgrade to the {} plan or above to run them.",
                    plan.as_str(),
                    PlanType::Growth.as_str()
                ),
            });
        }

        let ran = self
            .get_or_count_30d_workflow_runs(project_id)
            .await
            .map_err(|e| IngestError::Retry(format!("failed to count 30d workflow runs: {e}")))?;
        if ran >= allowed {
            return Ok(WorkflowEmailPlanOutcome::Refuse {
                refusal: format!(
                    "Workflow cannot run because it already ran {ran} in the last 30 days. Your current plan limit is {allowed}"
                ),
            });
        }

        Ok(WorkflowEmailPlanOutcome::Allow { plan: Some(plan) })
    }

    /// Delivers an email addressed to `workflow-<secretKey>@...` by enforcing project
    /// billing plan / unpaid-subscription / 30-day quota guards, creating a `WorkflowLog`
    /// row (`Scheduled` or `Workflow Count Exceeded`), incrementing the 30-day quota cache,
    /// and enqueuing a `Workflow:Run` job onto `QueueName::Workflow`, masking the bearer
    /// `workflow_secret_key` everywhere in the payload
    /// (`IncomingEmailWorkflowDelivery.ts` + `QueueWorkflow.addWorkflowToQueue`).
    async fn deliver_workflow_email(
        &self,
        workflow_secret_key: &str,
        data: &Value,
    ) -> Result<(), IngestError> {
        let Some(wf) = self
            .keys
            .find_workflow_by_incoming_email_key(workflow_secret_key)
            .await
            .map_err(|e| IngestError::Retry(e.to_string()))?
        else {
            tracing::debug!("incoming email addressed to unknown workflow key; ignoring");
            return Ok(());
        };
        if wf.trigger_id.as_deref() != Some("incoming-email")
            || wf.is_archived
            || !wf.is_enabled
            || wf.is_project_blocked
        {
            tracing::debug!(
                workflow_id = %wf.workflow_id,
                "workflow cannot accept incoming email (wrong trigger, archived, disabled, or blocked)"
            );
            return Ok(());
        }

        let now = Utc::now();
        let email = build_workflow_trigger_email(data, workflow_secret_key, now);
        let log_id = Uuid::new_v4();
        let trigger_values_text = email.to_string();
        let can_run_again = trigger_values_text.encode_utf16().count() <= 1024 * 1024;
        let time_prefix = now.format("%b %-d, %Y, %H:%M:%S UTC");

        let plan = match self.check_workflow_plan(wf.project_id).await? {
            WorkflowEmailPlanOutcome::Drop => return Ok(()),
            WorkflowEmailPlanOutcome::Refuse { refusal } => {
                let refusal_log = format!("{time_prefix}: {refusal}");
                sqlx::query(
                    r#"INSERT INTO "WorkflowLog"
                           ("_id", "version", "projectId", "workflowId", "workflowStatus", "isTestRun",
                            "canRunAgain", "triggerValues", "logs", "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, 'Workflow Count Exceeded', false, $4, $5, $6, $7, $7)"#,
                )
                .bind(log_id)
                .bind(wf.project_id)
                .bind(wf.workflow_id)
                .bind(can_run_again)
                .bind(can_run_again.then_some(trigger_values_text))
                .bind(&refusal_log)
                .bind(now)
                .execute(self.evaluator.pool())
                .await
                .map_err(|e| {
                    IngestError::Retry(format!("failed to create refused WorkflowLog: {e}"))
                })?;
                return Ok(());
            }
            WorkflowEmailPlanOutcome::Allow { plan } => plan,
        };

        let log_line = format!("{time_prefix}: Workflow {} Scheduled.", wf.workflow_id);

        sqlx::query(
            r#"INSERT INTO "WorkflowLog"
                   ("_id", "version", "projectId", "workflowId", "workflowStatus", "isTestRun",
                    "canRunAgain", "triggerValues", "logs", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Scheduled', false, $4, $5, $6, $7, $7)"#,
        )
        .bind(log_id)
        .bind(wf.project_id)
        .bind(wf.workflow_id)
        .bind(can_run_again)
        .bind(can_run_again.then_some(trigger_values_text))
        .bind(&log_line)
        .bind(now)
        .execute(self.evaluator.pool())
        .await
        .map_err(|e| IngestError::Retry(format!("failed to create WorkflowLog: {e}")))?;

        if plan.is_some_and(|p| workflow_runs_allowed(p) > 0) {
            self.increment_workflow_quota_cache(wf.project_id).await;
        }

        let queue = PgJobQueue::new(self.evaluator.pool().clone());
        let wf_queue = QueueName::Workflow;
        let mut job = EnqueueJob::new(
            wf_queue.as_str(),
            json!({
                "jobName": "Workflow:Run",
                "isScheduledRun": false,
                "dueAt": now.to_rfc3339(),
                "data": {
                    "data": email,
                    "workflowLogId": log_id.to_string(),
                    "workflowId": wf.workflow_id.to_string(),
                    "callChain": [],
                    "runOnlyComponentId": Value::Null,
                },
            }),
        );
        job.max_attempts = wf_queue.policy().retry.max_attempts;
        job.idempotency_key = Some(log_id.to_string());
        queue
            .enqueue(&job)
            .await
            .map_err(|e| IngestError::Retry(format!("failed to enqueue workflow run: {e}")))?;
        Ok(())
    }
}

/// Maximum character/byte length kept for incoming-email trigger `body` and `html-body`
/// (`IncomingEmailTrigger.MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH`).
const MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH: usize = 1024 * 1024;
const INCOMING_EMAIL_TRIGGER_TRUNCATED_SUFFIX: &str = "… [truncated]";
const GENERATED_INBOUND_KEY_PREFIXES: &[&str] = &["monitor", "workflow"];

/// Builds the normalized email object handed to a workflow's Incoming Email trigger,
/// matching `IncomingEmailTrigger.getReturnValues` / `normalizeReturnValues` and masking
/// both the receiving workflow's bearer secret key and every cross-resource generated
/// `monitor-<uuid>` / `workflow-<uuid>` inbound address key (`redactGeneratedInboundAddressKeys`).
pub fn build_workflow_trigger_email(
    data: &Value,
    workflow_secret_key: &str,
    now: DateTime<Utc>,
) -> Value {
    let from = normalize_address_line(data.get("emailFrom").or_else(|| data.get("from")));
    let to_source = data
        .get("emailToAddresses")
        .filter(|v| !is_empty_array(v))
        .or_else(|| data.get("emailTo"))
        .or_else(|| data.get("to"));
    let to = normalize_address_line(to_source);
    let cc_source = data
        .get("emailCcAddresses")
        .filter(|v| !is_empty_array(v))
        .or_else(|| data.get("emailCc"))
        .or_else(|| data.get("cc"));
    let cc = normalize_address_line(cc_source);
    let subject = value_to_text(data.get("emailSubject").or_else(|| data.get("subject")));
    let body = truncate_email_body(&value_to_text(
        data.get("emailBody").or_else(|| data.get("body")),
    ));
    let html_body = truncate_email_body(&value_to_text(
        data.get("emailBodyHtml")
            .or_else(|| data.get("html-body"))
            .or_else(|| data.get("htmlBody")),
    ));
    let headers = normalize_email_headers(data.get("emailHeaders").or_else(|| data.get("headers")));
    let attachments = normalize_email_attachments(
        data.get("attachments")
            .or_else(|| data.get("emailAttachments")),
    );
    let received_at = data
        .get("emailReceivedAt")
        .or_else(|| data.get("received-at"))
        .or_else(|| data.get("receivedAt"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| {
            DateTime::parse_from_rfc3339(s)
                .ok()
                .map(|dt| dt.with_timezone(&Utc).to_rfc3339())
        })
        .unwrap_or_else(|| now.to_rfc3339());

    let mut obj = Map::new();
    obj.insert("from".to_string(), Value::String(from));
    obj.insert("to".to_string(), Value::String(to));
    obj.insert("cc".to_string(), Value::String(cc));
    obj.insert("subject".to_string(), Value::String(subject));
    obj.insert("body".to_string(), Value::String(body));
    obj.insert("html-body".to_string(), Value::String(html_body));
    obj.insert("headers".to_string(), Value::Object(headers));
    obj.insert("attachments".to_string(), Value::Array(attachments));
    obj.insert("received-at".to_string(), Value::String(received_at));

    let masked_own = mask_secret_in_value(&Value::Object(obj), workflow_secret_key);
    redact_generated_inbound_address_keys(&masked_own, GENERATED_INBOUND_KEY_PREFIXES)
}

fn is_empty_array(v: &Value) -> bool {
    v.as_array().is_some_and(Vec::is_empty)
}

fn value_to_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn truncate_email_body(text: &str) -> String {
    if text.len() <= MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH
        && text.encode_utf16().count() <= MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH
    {
        return text.to_string();
    }
    let mut byte_end = 0usize;
    let mut utf16_units = 0usize;
    for (idx, ch) in text.char_indices() {
        let next_bytes = idx + ch.len_utf8();
        let next_utf16 = utf16_units + ch.len_utf16();
        if next_bytes > MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH
            || next_utf16 > MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH
        {
            break;
        }
        byte_end = next_bytes;
        utf16_units = next_utf16;
    }
    let mut out = String::with_capacity(byte_end + INCOMING_EMAIL_TRIGGER_TRUNCATED_SUFFIX.len());
    out.push_str(&text[..byte_end]);
    out.push_str(INCOMING_EMAIL_TRIGGER_TRUNCATED_SUFFIX);
    out
}

fn normalize_address_line(value: Option<&Value>) -> String {
    match value {
        Some(Value::Array(items)) => {
            let mut merged = Vec::new();
            let mut seen = HashSet::new();
            for item in items {
                if let Some(s) = item.as_str() {
                    for addr in parse_email_address_list(s) {
                        if seen.insert(addr.clone()) {
                            merged.push(addr);
                        }
                    }
                }
            }
            merged.join(", ")
        }
        other => {
            let text = value_to_text(other);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return String::new();
            }
            let parsed = parse_email_address_list(trimmed);
            if parsed.is_empty() {
                trimmed.to_string()
            } else {
                parsed.join(", ")
            }
        }
    }
}

/// Parses an RFC 5322 mailbox list (`"Doe, Jane" <jane@example.com>, bob@example.com`)
/// into deduplicated lowercased addresses (`EmailAddressList.parse`).
fn parse_email_address_list(header: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut angle_depth: usize = 0;
    let mut comment_depth: usize = 0;

    for ch in header.chars() {
        if in_quotes {
            current.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
            continue;
        }
        if ch == '"' {
            in_quotes = true;
            current.push(ch);
            continue;
        }
        match ch {
            '(' => comment_depth += 1,
            ')' => comment_depth = comment_depth.saturating_sub(1),
            '<' => angle_depth += 1,
            '>' => angle_depth = angle_depth.saturating_sub(1),
            ',' | ';' if angle_depth == 0 && comment_depth == 0 => {
                parts.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    parts.push(current);

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for part in parts {
        if let Some(addr) = extract_mailbox_address(&part) {
            if seen.insert(addr.clone()) {
                out.push(addr);
            }
        }
    }
    out
}

fn extract_mailbox_address(mailbox: &str) -> Option<String> {
    // Strip parenthesized comments `(Jane Doe)`.
    let mut stripped = String::with_capacity(mailbox.len());
    let mut depth: usize = 0;
    for ch in mailbox.chars() {
        if ch == '(' {
            depth += 1;
            stripped.push(' ');
        } else if ch == ')' && depth > 0 {
            depth -= 1;
            stripped.push(' ');
        } else if depth == 0 {
            stripped.push(ch);
        }
    }
    let mut text = stripped.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(without_gt) = text.strip_suffix('>') {
        if let Some(lt) = without_gt.rfind('<') {
            let inner = &without_gt[lt + 1..];
            if !inner.contains('<') && !inner.contains('>') {
                text = inner.trim();
            }
        }
    } else if !text.starts_with('"') {
        if let Some(colon) = text.rfind(':') {
            text = text[colon + 1..].trim();
        }
    }
    let lower = text.to_ascii_lowercase();
    is_bare_email_address(&lower).then_some(lower)
}

fn is_bare_email_address(s: &str) -> bool {
    let mut parts = s.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if local.is_empty() || domain.is_empty() {
        return false;
    }
    let valid_part = |part: &str| {
        !part.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '@' | '<' | '>' | '(' | ')' | '"' | ',' | ';' | ':' | '[' | ']' | '\\'
                )
        })
    };
    valid_part(local) && valid_part(domain)
}

fn normalize_email_headers(value: Option<&Value>) -> Map<String, Value> {
    let parsed_owned;
    let source = match value {
        Some(Value::String(raw)) => {
            if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw) {
                parsed_owned = Value::Object(obj);
                Some(&parsed_owned)
            } else {
                return parse_raw_email_headers(raw);
            }
        }
        other => other,
    };
    let Some(Value::Object(map)) = source else {
        return Map::new();
    };
    let mut out = Map::new();
    for (name, val) in map {
        let key = name.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        out.insert(key, Value::String(value_to_text(Some(val))));
    }
    out
}

/// Parses raw multi-line RFC 5322 header text (with optional folded continuation lines)
/// into a lowercase-keyed JSON object.
fn parse_raw_email_headers(raw: &str) -> Map<String, Value> {
    let mut unfolded: Vec<String> = Vec::new();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(prev) = unfolded.last_mut() {
                prev.push(' ');
                prev.push_str(line.trim());
            }
        } else {
            unfolded.push(line.to_string());
        }
    }
    let mut out = Map::new();
    for line in unfolded {
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        let key = name.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let val = val.trim();
        match out.get_mut(&key) {
            Some(Value::String(existing)) if !existing.is_empty() && !val.is_empty() => {
                existing.push_str(", ");
                existing.push_str(val);
            }
            _ => {
                out.insert(key, Value::String(val.to_string()));
            }
        }
    }
    out
}

fn normalize_email_attachments(value: Option<&Value>) -> Vec<Value> {
    let parsed_owned;
    let source = match value {
        Some(Value::String(raw)) => match serde_json::from_str::<Value>(raw) {
            Ok(v) => {
                parsed_owned = v;
                Some(&parsed_owned)
            }
            Err(_) => return Vec::new(),
        },
        other => other,
    };
    let Some(Value::Array(items)) = source else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let filename = value_to_text(obj.get("filename").or_else(|| obj.get("name")));
        let content_type = value_to_text(obj.get("contentType"));
        let size = obj
            .get("size")
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
            })
            .filter(|n| n.is_finite() && *n > 0.0)
            .map(|n| n.floor() as u64)
            .unwrap_or(0);
        out.push(json!({
            "filename": filename,
            "contentType": content_type,
            "size": size,
        }));
    }
    out
}

/// Redacts all generated inbound address keys (`<prefix>-<uuid>`) matching any of
/// `prefixes` (e.g. `["monitor", "workflow"]`) across every string and object key
/// (`MonitorPayloadRedaction.redactGeneratedInboundAddressKeys`).
pub fn redact_generated_inbound_address_keys(value: &Value, prefixes: &[&str]) -> Value {
    if prefixes.is_empty() {
        return value.clone();
    }
    match value {
        Value::String(s) => Value::String(redact_inbound_keys_in_str(s, prefixes)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| redact_generated_inbound_address_keys(v, prefixes))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    (
                        redact_inbound_keys_in_str(k, prefixes),
                        redact_generated_inbound_address_keys(v, prefixes),
                    )
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn is_ascii_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_uuid_ascii_bytes(bytes: &[u8]) -> bool {
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn redact_inbound_keys_in_str(text: &str, prefixes: &[&str]) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let at_word_start = i == 0 || !is_ascii_word_byte(bytes[i - 1]);
        if at_word_start {
            let mut matched = None;
            for prefix in prefixes {
                let plen = prefix.len();
                let end = i + plen + 1 + 36;
                if end <= bytes.len()
                    && bytes[i + plen] == b'-'
                    && bytes[i..i + plen].eq_ignore_ascii_case(prefix.as_bytes())
                    && is_uuid_ascii_bytes(&bytes[i + plen + 1..end])
                    && (end == bytes.len() || !is_ascii_word_byte(bytes[end]))
                {
                    matched = Some((plen, end));
                    break;
                }
            }
            if let Some((plen, end)) = matched {
                out.push_str(&text[i..i + plen]);
                out.push_str("-[REDACTED]");
                i = end;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn mask_secret_in_value(value: &Value, secret: &str) -> Value {
    if secret.is_empty() {
        return value.clone();
    }
    match value {
        Value::String(s) => Value::String(replace_ascii_case_insensitive(s, secret, "[REDACTED]")),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| mask_secret_in_value(v, secret))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    (
                        replace_ascii_case_insensitive(k, secret, "[REDACTED]"),
                        mask_secret_in_value(v, secret),
                    )
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn replace_ascii_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let hay_lower = haystack.to_ascii_lowercase();
    let needle_lower = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut last = 0;
    for (idx, _) in hay_lower.match_indices(&needle_lower) {
        out.push_str(&haystack[last..idx]);
        out.push_str(replacement);
        last = idx + needle.len();
    }
    out.push_str(&haystack[last..]);
    out
}

/// Extracts the configured rolling lookback window (in seconds) for any telemetry or
/// infrastructure monitor step (`TelemetryMonitorEvaluator::evaluate_monitor`).
pub fn step_lookback_seconds(mtype: &str, step: &Map<String, Value>) -> i64 {
    match mtype {
        monitor_type::LOGS => extract_lookback_seconds_with_default(
            step.get("logMonitor").and_then(Value::as_object),
            "lastXSecondsOfLogs",
            None,
            DEFAULT_LOGS_LOOKBACK_SECONDS,
        ),
        monitor_type::TRACES => extract_lookback_seconds_with_default(
            step.get("traceMonitor").and_then(Value::as_object),
            "lastXSecondsOfSpans",
            None,
            DEFAULT_TRACES_LOOKBACK_SECONDS,
        ),
        monitor_type::EXCEPTIONS => extract_lookback_seconds_with_default(
            step.get("exceptionMonitor").and_then(Value::as_object),
            "lastXSecondsOfExceptions",
            None,
            DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS,
        ),
        monitor_type::PROFILES => extract_lookback_seconds_with_default(
            step.get("profileMonitor").and_then(Value::as_object),
            "lastXSecondsOfProfiles",
            None,
            DEFAULT_PROFILES_LOOKBACK_SECONDS,
        ),
        monitor_type::SECURITY_EVENTS => extract_lookback_seconds_with_default(
            step.get("securityEventsMonitor")
                .or_else(|| step.get("securityEventMonitor"))
                .and_then(Value::as_object),
            "lastXSecondsOfEvents",
            None,
            DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS,
        ),
        monitor_type::LLM => extract_lookback_seconds_with_default(
            step.get("llmMonitor").and_then(Value::as_object),
            "lastXSecondsOfCalls",
            Some("lastXSecondsOfSpans"),
            DEFAULT_LLM_LOOKBACK_SECONDS,
        )
        .min(MAX_LLM_LOOKBACK_SECONDS),
        mt if is_metric_backed_monitor_type(mt) => extract_lookback_seconds_with_default(
            metric_config_for_step(step, mt),
            "lastXSecondsOfMetrics",
            None,
            default_metric_lookback_seconds(mt),
        ),
        _ => DEFAULT_LOOKBACK_SECONDS,
    }
}

/// Evaluates Probe Status monitors as Node's `ProbeStatusMonitorEvaluator` does: each
/// step on the probes it names, as its project may see them (its own probes and the
/// global ones), from their Connection Status and whether they are behind
/// ([`crate::probe_behind`]), handed to the pipeline every monitor goes through. A step
/// that names no probe, or none the project can still see, is not judged: the monitor
/// keeps the status it has rather than claim that probes nobody can see are connected.
#[derive(Debug, Clone)]
pub struct ProbeStatusMonitorEvaluator {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
}

/// Probe Status monitors read at a time (`WATCHER_PAGE_SIZE`).
const PROBE_STATUS_MONITOR_PAGE_SIZE: i64 = 100;

/// The Probe Status monitors that may be evaluated, after `$3` by id, of project `$2`
/// when one is given: enabled (`MonitorService.getEnabledMonitorQuery`), in a project
/// that is served (`ProjectService.getActiveProjectStatusQuery`).
const PROBE_STATUS_MONITORS_SQL: &str = r#"SELECT m."_id", m."projectId", m."monitorSteps"
   FROM "Monitor" m
   JOIN "Project" p ON p."_id" = m."projectId"
   WHERE m."monitorType" = $1
     AND m."deletedAt" IS NULL
     AND m."isArchived" = false
     AND m."disableActiveMonitoring" = false
     AND m."disableActiveMonitoringBecauseOfManualIncident" = false
     AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
     AND p."deletedAt" IS NULL
     AND p."isBlocked" = false
     AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
     AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
     AND ($2::uuid IS NULL OR m."projectId" = $2::uuid)
     AND ($3::uuid IS NULL OR m."_id" > $3::uuid)
   ORDER BY m."_id" ASC
   LIMIT $4"#;

/// A Probe Status monitor as the evaluator reads it.
#[derive(Debug, Clone)]
struct ProbeStatusMonitor {
    id: Uuid,
    project_id: Uuid,
    steps: Value,
}

/// A probe a step watches, as its project may see it.
#[derive(Debug, Clone)]
struct WatchableProbe {
    id: Uuid,
    name: Option<String>,
    is_global_probe: bool,
    connection_status: Option<String>,
    last_alive: Option<DateTime<Utc>>,
    behind: ProbeBehind,
}

/// Each probe once, in the order first given, compared without regard to case; anything
/// that is not a non-empty string is left out (`MonitorStepProbeStatusMonitorUtil.normalizeProbeIds`).
pub fn normalize_probe_ids(value: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty() && seen.insert(id.to_ascii_lowercase()))
        .map(ToString::to_string)
        .collect()
}

/// The steps of a monitor, in order, as stored
/// (`monitorSteps.data.monitorStepsInstanceArray`, each step's value).
fn monitor_step_list(steps: &Value) -> Vec<&Map<String, Value>> {
    steps
        .pointer("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|step| step.get("value").and_then(Value::as_object))
        .collect()
}

/// The probes a step watches (`ProbeStatusMonitorEvaluator.getWatchedProbeIds`).
fn watched_probe_ids(step: &Map<String, Value>) -> Vec<String> {
    normalize_probe_ids(
        step.get("probeStatusMonitor")
            .and_then(|monitor| monitor.get("probeIds")),
    )
}

/// What a step's criteria judge (`ProbeStatusMonitorUtil.buildResponse`): the step's
/// probes in its order, each once, connected exactly when its Connection Status is
/// Connected, and behind only while connected; a probe named but not seen is a missing
/// probe, counted neither way.
fn probe_status_response(
    monitor: &ProbeStatusMonitor,
    step_id: &str,
    probe_ids: &[String],
    probes: &[WatchableProbe],
    checked_at: DateTime<Utc>,
) -> Value {
    let by_id: std::collections::HashMap<String, &WatchableProbe> = probes
        .iter()
        .map(|probe| (probe.id.to_string(), probe))
        .collect();
    let mut watched = Vec::new();
    let mut missing = Vec::new();
    let (mut connected, mut behind) = (0_u64, 0_u64);
    for probe_id in probe_ids {
        let Some(probe) = by_id.get(&probe_id.to_ascii_lowercase()) else {
            missing.push(Value::String(probe_id.clone()));
            continue;
        };
        let is_connected = probe.connection_status.as_deref() == Some(CONNECTED);
        let mut entry = json!({
            "probeId": probe.id.to_string(),
            "probeName": probe
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or("Probe"),
            "isGlobalProbe": probe.is_global_probe,
            "isConnected": is_connected,
        });
        if let Some(last_alive) = probe.last_alive {
            entry["lastAliveAt"] = json!(iso_ms(last_alive));
        }
        if let Some(since) = probe.behind.behind_since().filter(|_| is_connected) {
            entry["isBehind"] = json!(true);
            entry["behindSince"] = json!(iso_ms(since));
            entry["behindOn"] = json!(probe.behind.behind_on());
            behind += 1;
        }
        if is_connected {
            connected += 1;
        }
        watched.push(entry);
    }
    let total = watched.len() as u64;
    json!({
        "projectId": monitor.project_id.to_string(),
        "monitorId": monitor.id.to_string(),
        "monitorStepId": step_id,
        "probes": watched,
        "connectedProbeCount": connected,
        "disconnectedProbeCount": total - connected,
        "behindProbeCount": behind,
        "missingProbeIds": missing,
        "checkedAt": iso_ms(checked_at),
    })
}

fn iso_ms(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl ProbeStatusMonitorEvaluator {
    /// Creates a `Probe Status` monitor evaluator.
    pub fn new(pool: PgPool, evaluator: PgMonitorEvaluator) -> Self {
        Self { pool, evaluator }
    }

    /// The probes, of those named, that `project_id` may watch: the global probes and
    /// its own, not deleted (`findWatchableProbes`). A probe of another project is never
    /// read, so naming one tells this project nothing about it.
    async fn find_watchable_probes(
        &self,
        project_id: Uuid,
        probe_ids: &[String],
    ) -> Result<Vec<WatchableProbe>, sqlx::Error> {
        let ids: Vec<Uuid> = probe_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "isGlobalProbe", "connectionStatus", "lastAlive",
                      "checksLateSince", "checksLastLateAt", "checksLastLateDueAt",
                      "devicePollsLateSince", "devicePollsLastLateAt", "devicePollsLastLateDueAt"
               FROM "Probe"
               WHERE "_id" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL
                 AND ("isGlobalProbe" = true OR "projectId" = $2)"#,
        )
        .bind(&ids)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(WatchableProbe {
                    id: row.try_get("_id")?,
                    name: row.try_get("name")?,
                    is_global_probe: row.try_get("isGlobalProbe")?,
                    connection_status: row.try_get("connectionStatus")?,
                    last_alive: row.try_get("lastAlive")?,
                    behind: ProbeBehind::from_row(row)?,
                })
            })
            .collect()
    }

    /// What each of the monitor's steps is judged on now (`buildResponses`): its step id
    /// and the response its criteria read, for the steps that watch a probe the project
    /// can see.
    async fn build_responses(
        &self,
        monitor: &ProbeStatusMonitor,
        checked_at: DateTime<Utc>,
    ) -> Result<Vec<(String, Value)>, sqlx::Error> {
        let mut responses = Vec::new();
        for step in monitor_step_list(&monitor.steps) {
            let probe_ids = watched_probe_ids(step);
            let Some(step_id) = stored_id(step.get("id")) else {
                continue;
            };
            if probe_ids.is_empty() {
                continue;
            }
            let probes = self
                .find_watchable_probes(monitor.project_id, &probe_ids)
                .await?;
            if probes.is_empty() {
                tracing::debug!(
                    monitor_id = %monitor.id,
                    step_id = %step_id,
                    "Probe Status monitor watches no probe it can still see in this step. Leaving its status as it is."
                );
                continue;
            }
            let response =
                probe_status_response(monitor, &step_id, &probe_ids, &probes, checked_at);
            responses.push((step_id, response));
        }
        Ok(responses)
    }

    /// Evaluates one monitor, step by step (`evaluateMonitor`): one evaluation for each
    /// step judged.
    async fn evaluate(
        &self,
        monitor: &ProbeStatusMonitor,
        now: DateTime<Utc>,
    ) -> Result<Vec<Evaluation>, EvaluationError> {
        let mut evaluations = Vec::new();
        for (step_id, response) in self.build_responses(monitor, now).await? {
            evaluations.push(
                self.evaluator
                    .evaluate_probe_status_step(monitor.id, &step_id, &response, now)
                    .await?,
            );
        }
        Ok(evaluations)
    }

    /// Evaluates the Probe Status monitor `monitor_id` as it is stored now, one
    /// evaluation for each step judged (`evaluateMonitorById`). A monitor of another type
    /// is refused.
    pub async fn evaluate_monitor(
        &self,
        monitor_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<Evaluation>, EvaluationError> {
        let row = sqlx::query(
            r#"SELECT "projectId", "monitorType", "monitorSteps" FROM "Monitor"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let monitor_type: Option<String> = row.try_get("monitorType")?;
        if monitor_type.as_deref() != Some(monitor_type::PROBE_STATUS) {
            return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
        }
        let monitor = ProbeStatusMonitor {
            id: monitor_id,
            project_id: row.try_get("projectId")?,
            steps: row
                .try_get::<Option<Value>, _>("monitorSteps")?
                .unwrap_or(Value::Null),
        };
        self.evaluate(&monitor, now).await
    }

    /// A page of the Probe Status monitors that may be evaluated.
    async fn monitor_page(
        &self,
        project_id: Option<Uuid>,
        after: Option<Uuid>,
    ) -> Result<Vec<ProbeStatusMonitor>, sqlx::Error> {
        let rows = sqlx::query(PROBE_STATUS_MONITORS_SQL)
            .bind(monitor_type::PROBE_STATUS)
            .bind(project_id)
            .bind(after)
            .bind(PROBE_STATUS_MONITOR_PAGE_SIZE)
            .bind(
                ACTIVE_SUBSCRIPTION_STATUSES
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
            )
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| {
                Ok(ProbeStatusMonitor {
                    id: row.try_get("_id")?,
                    project_id: row.try_get("projectId")?,
                    steps: row
                        .try_get::<Option<Value>, _>("monitorSteps")?
                        .unwrap_or(Value::Null),
                })
            })
            .collect()
    }

    /// Evaluates every Probe Status monitor that may be evaluated, a page at a time,
    /// until none is left or `deadline` passes (`ProbeStatusMonitor:CheckProbeStatus`).
    /// A monitor whose evaluation fails is logged, and the sweep comes back to it a
    /// minute later; the monitors evaluated and those that failed are returned.
    pub async fn evaluate_due_monitors(
        &self,
        now: DateTime<Utc>,
        deadline: &ou_workers::execution::JobDeadline,
    ) -> Result<(u64, u64), EvaluationError> {
        let (mut evaluated, mut failed) = (0_u64, 0_u64);
        let mut after = None;
        loop {
            if deadline.has_passed() {
                break;
            }
            let page = self.monitor_page(None, after).await?;
            for monitor in &page {
                if deadline.has_passed() {
                    break;
                }
                match self.evaluate(monitor, now).await {
                    Ok(_) => evaluated += 1,
                    Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
                    Err(error) => {
                        failed += 1;
                        tracing::warn!(
                            monitor_id = %monitor.id,
                            error = %error,
                            "ProbeStatusMonitor:CheckProbeStatus evaluation failed"
                        );
                    }
                }
            }
            if page.len() < PROBE_STATUS_MONITOR_PAGE_SIZE as usize {
                break;
            }
            after = page.last().map(|monitor| monitor.id);
        }
        Ok((evaluated, failed))
    }

    /// The Probe Status monitors that watch `probe_id`: a project's own probe only from
    /// its project, a global probe from any (`findMonitorsWatchingProbe`).
    async fn monitors_watching_probe(
        &self,
        probe_id: Uuid,
    ) -> Result<Vec<ProbeStatusMonitor>, sqlx::Error> {
        let probe: Option<(Option<Uuid>, bool)> = sqlx::query_as(
            r#"SELECT "projectId", "isGlobalProbe" FROM "Probe"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(probe_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((project_id, is_global_probe)) = probe else {
            return Ok(Vec::new());
        };
        if !is_global_probe && project_id.is_none() {
            return Ok(Vec::new());
        }
        let scope = if is_global_probe { None } else { project_id };
        let key = probe_id.to_string();
        let mut watchers = Vec::new();
        let mut after = None;
        loop {
            let page = self.monitor_page(scope, after).await?;
            let is_last = page.len() < PROBE_STATUS_MONITOR_PAGE_SIZE as usize;
            after = page.last().map(|monitor| monitor.id);
            watchers.extend(page.into_iter().filter(|monitor| {
                monitor_step_list(&monitor.steps).iter().any(|step| {
                    watched_probe_ids(step)
                        .iter()
                        .any(|id| id.eq_ignore_ascii_case(&key))
                })
            }));
            if is_last || after.is_none() {
                return Ok(watchers);
            }
        }
    }

    /// A probe's connection status flipped, or it fell behind or caught up: every monitor
    /// watching it is evaluated now (`evaluateMonitorsWatchingProbe`). Never fails: the
    /// minute sweep catches anything missed here.
    pub async fn evaluate_monitors_watching_probe(&self, probe_id: Uuid, now: DateTime<Utc>) {
        let monitors = match self.monitors_watching_probe(probe_id).await {
            Ok(monitors) => monitors,
            Err(error) => {
                tracing::error!(
                    probe_id = %probe_id,
                    error = %error,
                    "The Probe Status monitors watching a probe could not be read. The minute sweep evaluates them."
                );
                return;
            }
        };
        for monitor in monitors {
            match self.evaluate(&monitor, now).await {
                Ok(_) | Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
                Err(error) => tracing::error!(
                    probe_id = %probe_id,
                    monitor_id = %monitor.id,
                    error = %error,
                    "A Probe Status monitor watching a probe could not be evaluated. The minute sweep evaluates it."
                ),
            }
        }
    }
}

/// Cron-triggered sweep executor for `Probe Status` monitors
/// (`ProbeStatusMonitor:CheckProbeStatus`).
#[derive(Debug, Clone)]
pub struct ProbeStatusMonitorSweepExecutor {
    evaluator: Arc<ProbeStatusMonitorEvaluator>,
}

impl ProbeStatusMonitorSweepExecutor {
    /// Creates a `ProbeStatusMonitor:CheckProbeStatus` sweep executor.
    pub fn new(evaluator: Arc<ProbeStatusMonitorEvaluator>) -> Self {
        Self { evaluator }
    }
}

#[async_trait]
impl DomainJobExecutor for ProbeStatusMonitorSweepExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (evaluated, failed) = self
            .evaluator
            .evaluate_due_monitors(Utc::now(), &ctx.deadline)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        // A monitor whose evaluation failed fails the run, once the rest were evaluated (#13052).
        ctx.report.partial("monitors", failed, evaluated, None);
        Ok(JobExecutionResult {
            records_processed: evaluated,
            summary: format!(
                "{PROBE_STATUS_MONITOR_CHECK_JOB}: evaluated {evaluated} probe status monitors"
            ),
        })
    }
}

/// Registers [`ProbeStatusMonitorSweepExecutor`] on `registry` under
/// `"ProbeStatusMonitor:CheckProbeStatus"`.
pub fn register_probe_status_monitor_executor(
    registry: &mut DomainExecutorRegistry,
    evaluator: Arc<ProbeStatusMonitorEvaluator>,
) {
    registry.register_job(
        PROBE_STATUS_MONITOR_CHECK_JOB,
        Arc::new(ProbeStatusMonitorSweepExecutor::new(evaluator)),
    );
}
