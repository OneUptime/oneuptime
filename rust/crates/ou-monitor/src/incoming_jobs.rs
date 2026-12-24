//! The worker's side of an Incoming Request monitor (`#14140`, `#14207`, `#14216`):
//!
//! - [`IncomingRequestJob`] (Node's `processIncomingRequestJobFromQueue` /
//!   `processIncomingRequestFromQueue`): evaluates a single queued request (including
//!   upgrade-compatibility `coalescedPayloadId` slots in [`IncomingRequestLatestPayloadStore`])
//!   using [`IncomingRequestReceivedAtStore`] arrival timestamps.
//! - [`IncomingRequestPendingJob`] (Node's `processPendingIncomingRequestsFromQueue`):
//!   works through a monitor's bounded FIFO waiting list in [`IncomingRequestPendingStore`]
//!   one request at a time in arrival order for grouped monitors (reporting skipped counts
//!   on the monitor's log) or evaluating only the newest for ungrouped monitors.
//! - [`MonitorSweepEvaluationJob`] (Node's `processMonitorSweepEvaluationFromQueue`):
//!   evaluates sweep-dispatched monitor checks fanned out across `MonitorIngest` worker pods.
//! - [`CheckHeartbeat`] (Node's `IncomingRequestMonitor:CheckHeartbeat`):
//!   renews its 60s sweep lock while running, batches check-stamp write fencing, tracks
//!   latest arrivals via [`IncomingRequestReceivedAtStore::track_batch`], skips unchanged
//!   fresh monitors via [`MonitorHeartbeatState::can_skip_evaluation_batch`], honors arrival-store
//!   restart grace and receiving-outage grace, and bulk-dispatches due monitors to
//!   `MonitorIngest` (unless `MONITOR_SWEEP_INLINE_ONLY=true`).

use crate::criteria::{check_on, filter_type};
use crate::edge::KnownKeys;
use crate::evaluation_summary::SkippedIncomingRequestsNote;
use crate::evaluator::{
    id_in, refusals, Evaluation, EvaluationError, NotEvaluatedRecord, PgMonitorEvaluator,
};
use crate::grouping::steps_configure_grouping;
use crate::heartbeat_state::{
    HeartbeatArrivalKind, HeartbeatEvaluation, HeartbeatKind, HeartbeatWrite,
    MonitorHeartbeatState, CHECK_STAMP_WRITE_EVERY_SECONDS,
};
use crate::incoming_request::{
    from_kept_text, iso_time, object_id_json, redact_monitor_secret,
    redact_monitor_secret_in_order, to_millisecond, IncomingMonitorRequest, IncomingRequestJobData,
    INCOMING_REQUEST,
};
use crate::incoming_request_stores::{
    IncomingRequestLatestPayloadStore, IncomingRequestPendingStore, IncomingRequestReceivedAtStore,
    PendingIncomingRequest, SkippedIncomingRequests, DEFAULT_MAX_REQUESTS_PER_JOB,
};
use crate::incoming_secrets::SecretGate;
use crate::infra_scoping::MAX_MONITOR_WINDOW_MINUTES;
use crate::ingest_jobs::{
    incoming_request_pending_job, jobs, monitor_sweep_evaluation_job, IngestError, IngestJob,
};
use crate::json::truthy;
use crate::lock_renewal::{DistributedLockRenewer, EvaluationLockGuard, LockLeaseRenewer};
use crate::monitor_keys::{KeySecrets, MonitorKeyColumn, MonitorKeys, PresentedKey};
use crate::probe_store::ACTIVE_SUBSCRIPTION_STATUSES;
use crate::receiving_coverage::TELEMETRY_EVALUATION_MAX_DEFERRAL_MS;
use crate::records::{criteria_of_steps, steps_of_row};
use crate::telemetry_monitor::ProbeStatusMonitorEvaluator;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, DistributedLock};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use uuid::Uuid;

/// How many times a waiting incoming request is tried before it is skipped
/// (`ProcessIncomingRequestIngest.MAX_ATTEMPTS_PER_REQUEST`).
pub const MAX_ATTEMPTS_PER_REQUEST: u64 = 3;

/// Delay before queuing the next job for a monitor's waiting requests after a job's
/// final attempt failed (`ProcessIncomingRequestIngest.RETRY_WAITING_REQUESTS_AFTER_MS`).
pub const RETRY_WAITING_REQUESTS_AFTER: Duration = Duration::from_secs(60);

/// Concurrency cap for inline sweep work (`MonitorSweep.MONITOR_SWEEP_CONCURRENCY`).
pub const MONITOR_SWEEP_CONCURRENCY: usize = 10;

/// Bulk enqueue chunk size (`TelemetryQueueService.addMonitorSweepEvaluationJobsBulk`).
const SWEEP_BULK_CHUNK_SIZE: usize = 500;

/// The refusals that say a monitor is not being checked, which end its
/// request as handled (`isNotCheckedRefusal`).
fn is_not_checked_refusal(refusal: &str) -> bool {
    [
        refusals::MONITOR_ARCHIVED,
        refusals::MONITOR_DISABLED,
        refusals::MONITOR_DISABLED_BY_MANUAL_INCIDENT,
        refusals::MONITOR_DISABLED_BY_MAINTENANCE,
    ]
    .contains(&refusal)
}

fn retry(error: sqlx::Error) -> IngestError {
    IngestError::Retry(format!("The monitor's tables could not be read: {error}"))
}

/// Pluggable job-queue sink used by [`IncomingRequestPendingJob`] and [`CheckHeartbeat`]
/// to enqueue follow-up and sweep-evaluation jobs on `MonitorIngest`.
#[async_trait]
pub trait MonitorIngestQueueSink: Send + Sync + fmt::Debug {
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, String>;
    async fn enqueue_many(&self, jobs: &[EnqueueJob]) -> Result<u64, String>;
}

/// [`MonitorIngestQueueSink`] backed by PostgreSQL [`PgJobQueue`].
#[derive(Debug, Clone)]
pub struct PgMonitorIngestQueueSink {
    queue: PgJobQueue,
}

impl PgMonitorIngestQueueSink {
    pub fn new(pool: PgPool) -> Self {
        Self {
            queue: PgJobQueue::new(pool),
        }
    }
}

#[async_trait]
impl MonitorIngestQueueSink for PgMonitorIngestQueueSink {
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, String> {
        self.queue.enqueue(job).await.map_err(|e| e.to_string())
    }

    async fn enqueue_many(&self, jobs: &[EnqueueJob]) -> Result<u64, String> {
        self.queue
            .enqueue_many(jobs)
            .await
            .map_err(|e| e.to_string())
    }
}

/// Converts [`SkippedIncomingRequests`] into the evaluation-summary note
/// (`ProcessIncomingRequestIngest.toSkippedIncomingRequestsNote`).
pub fn to_skipped_incoming_requests_note(
    skipped: &SkippedIncomingRequests,
) -> SkippedIncomingRequestsNote {
    SkippedIncomingRequestsNote {
        over_limit: skipped.over_limit,
        over_request_limit: skipped.over_request_limit,
        request_limit: skipped.request_limit,
        over_byte_limit: skipped.over_byte_limit,
        byte_limit: skipped.byte_limit,
        after_failures: skipped.after_failures,
        attempts: MAX_ATTEMPTS_PER_REQUEST,
    }
}

// ============================================================================
// 1. IncomingRequestJob (single request & coalescedPayloadId upgrade path)
// ============================================================================

/// A request for an Incoming Request monitor, queued directly on `MonitorIngest`
/// (with coalescing off, or by an earlier release carrying `coalescedPayloadId`).
#[derive(Debug, Clone)]
pub struct IncomingRequestJob {
    evaluator: PgMonitorEvaluator,
    keys: MonitorKeys,
    gate: SecretGate,
    known_keys: Option<KnownKeys>,
    received_at_store: Option<IncomingRequestReceivedAtStore>,
    latest_payload_store: Option<IncomingRequestLatestPayloadStore>,
}

impl IncomingRequestJob {
    pub fn new(evaluator: PgMonitorEvaluator, keys: MonitorKeys, gate: SecretGate) -> Self {
        Self {
            evaluator,
            keys,
            gate,
            known_keys: None,
            received_at_store: None,
            latest_payload_store: None,
        }
    }

    /// Tells the endpoint which keys are real monitors' in `known_keys`.
    pub fn with_known_keys(mut self, known_keys: KnownKeys) -> Self {
        self.known_keys = Some(known_keys);
        self
    }

    /// Attaches [`IncomingRequestReceivedAtStore`] so worker evaluations track and read
    /// back monotonic edge arrival timestamps (`IncomingRequestReceivedAtStore.track`).
    pub fn with_received_at_store(mut self, store: IncomingRequestReceivedAtStore) -> Self {
        self.received_at_store = Some(store);
        self
    }

    /// Attaches [`IncomingRequestLatestPayloadStore`] for upgrade-compatibility jobs
    /// carrying `coalescedPayloadId`.
    pub fn with_latest_payload_store(mut self, store: IncomingRequestLatestPayloadStore) -> Self {
        self.latest_payload_store = Some(store);
        self
    }

    /// Underlying monitor key lookup helper.
    pub fn keys(&self) -> &MonitorKeys {
        &self.keys
    }

    /// Entry point matching Node's `processIncomingRequestJobFromQueue`: handles
    /// `coalescedPayloadId` via [`IncomingRequestLatestPayloadStore`] when present,
    /// otherwise evaluates `data` directly.
    pub async fn apply_at(
        &self,
        data: &Value,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let job = IncomingRequestJobData::read(data)
            .map_err(|message| IngestError::Dropped(message.to_string()))?;

        if let Some(ref coalesced_id) = job.coalesced_payload_id {
            let Some(latest_store) = &self.latest_payload_store else {
                return self.apply_direct_at(&job, None, now).await;
            };
            let latest = latest_store
                .get_latest(&job.secret_key)
                .await
                .map_err(IngestError::Retry)?;
            let Some(latest) = latest else {
                tracing::debug!(
                    "Incoming request {coalesced_id} needs no evaluation: a request at least as new was already evaluated for its monitor."
                );
                return Ok(None);
            };
            if latest.payload_id != *coalesced_id {
                tracing::debug!(
                    "Incoming request {coalesced_id} was superseded: evaluating the monitor's newest request {} instead.",
                    latest.payload_id
                );
            }
            let latest_job = IncomingRequestJobData::read(&latest.payload)
                .map_err(|message| IngestError::Dropped(message.to_string()))?;
            let result = self.apply_direct_at(&latest_job, None, now).await;
            match &result {
                Ok(_) | Err(IngestError::Dropped(_)) => {
                    latest_store
                        .clear_if_unchanged(&job.secret_key, &latest.payload_id)
                        .await;
                }
                Err(IngestError::Retry(_)) => {}
            }
            return result;
        }

        self.apply_direct_at(&job, None, now).await
    }

    /// Evaluates one request payload at `now`, optionally attaching
    /// `skipped` to its evaluation summary. Returns `Ok(Some(eval))` when evaluated
    /// against criteria, `Ok(None)` when refused by secret policy or listed as not
    /// evaluated for a paused monitor.
    pub async fn apply_one_at(
        &self,
        data: &Value,
        skipped: Option<&SkippedIncomingRequestsNote>,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let job = IncomingRequestJobData::read(data)
            .map_err(|message| IngestError::Dropped(message.to_string()))?;
        self.apply_direct_at(&job, skipped, now).await
    }

    async fn apply_direct_at(
        &self,
        job: &IncomingRequestJobData,
        skipped: Option<&SkippedIncomingRequestsNote>,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let column = MonitorKeyColumn::IncomingRequest;
        let found = self
            .keys
            .find_monitor(column, &job.secret_key, INCOMING_REQUEST)
            .await
            .map_err(retry)?;
        let Some(monitor) = found else {
            if let Some(known_keys) = &self.known_keys {
                known_keys.forget(&job.secret_key).await;
            }
            return Err(IngestError::Dropped(
                refusals::MONITOR_NOT_FOUND.to_string(),
            ));
        };
        if let Some(known_keys) = &self.known_keys {
            known_keys.remember(&[job.secret_key.as_str()]).await;
        }
        let decision = self
            .gate
            .decide_in_worker(
                monitor.project_id,
                monitor.monitor_id,
                &job.presented_secret_hashes,
                &job.request_headers,
                job.signature_problem.as_deref(),
                now,
            )
            .await
            .map_err(retry)?;
        if decision.is_refused {
            tracing::debug!(
                "Incoming request for monitor {} refused: its project requires an incoming request secret ({:?}).",
                monitor.monitor_id,
                decision.verdict
            );
            return Ok(None);
        }

        let checked_at = to_millisecond(now);
        let initial_received = job.received_at(checked_at);
        let latest_received = match &self.received_at_store {
            Some(store) => store.track(Some(&job.secret_key), initial_received).await,
            None => initial_received,
        };
        let received_at = to_millisecond(IncomingRequestReceivedAtStore::get_received_at_as_of(
            latest_received,
            checked_at,
        ));

        let headers =
            redact_monitor_secret(&Value::Object(decision.request_headers), &job.secret_key);
        let request = IncomingMonitorRequest {
            project_id: monitor.project_id,
            monitor_id: monitor.monitor_id,
            request_headers: headers.as_object().cloned().unwrap_or_default(),
            request_body: job
                .request_body
                .as_ref()
                .map(|body| redact_monitor_secret_in_order(body, &job.secret_key)),
            request_method: job.http_method(),
            received_at,
            checked_at,
            received_via_probe_id: job.received_via_probe(),
            answered_verification: job.answered_verification(),
        };
        if let Some(reason) = monitor.pause_reason {
            tracing::debug!(
                "Incoming request received for monitor {}, which is not being checked ({}): listed as not evaluated.",
                monitor.monitor_id,
                reason.as_str()
            );
            self.evaluator
                .record_not_evaluated(NotEvaluatedRecord {
                    project_id: monitor.project_id,
                    monitor_id: monitor.monitor_id,
                    monitor_type: INCOMING_REQUEST,
                    keep_response_content: monitor.keep_response_content,
                    check_payload: &request.to_json(),
                    reason,
                    now,
                })
                .await;
            return Ok(None);
        }
        let presented = PresentedKey {
            column,
            key: &job.secret_key,
            secrets: self.keys.secrets(),
        };
        let evaluated = self
            .evaluator
            .evaluate_incoming_request_with_options(
                &request.to_json(),
                Some(presented),
                skipped,
                now,
            )
            .await;
        if let Err(EvaluationError::Refused(refusal)) = &evaluated {
            if *refusal == refusals::MONITOR_NOT_FOUND {
                if let Some(known_keys) = &self.known_keys {
                    known_keys.forget(&job.secret_key).await;
                }
            }
        }
        settle(evaluated)
    }
}

/// How a request's evaluation ends its job: judged, or handled without
/// being judged when its monitor stopped being checked after it was found
/// (`isNotCheckedRefusal`); dropped or tried again as the error says.
pub fn settle(
    evaluated: Result<Evaluation, EvaluationError>,
) -> Result<Option<Evaluation>, IngestError> {
    match evaluated {
        Ok(evaluation) => Ok(Some(evaluation)),
        Err(EvaluationError::Refused(refusal)) if is_not_checked_refusal(refusal) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[async_trait]
impl IngestJob for IncomingRequestJob {
    fn job_name(&self) -> &'static str {
        jobs::INCOMING_REQUEST_INGEST
    }

    async fn apply(&self, data: &Value) -> Result<Option<Evaluation>, IngestError> {
        self.apply_at(data, Utc::now()).await
    }

    async fn give_up(&self, data: &Value, error: &str) {
        let key = data.get("secretKey").and_then(Value::as_str);
        let column = MonitorKeyColumn::IncomingRequest;
        let found = self
            .keys
            .find_monitor(column, key.unwrap_or_default(), INCOMING_REQUEST)
            .await;
        let monitor_id = found.ok().flatten().map(|found| found.monitor_id);
        self.evaluator.give_up_check(monitor_id, error).await;
    }
}

// ============================================================================
// 2. IncomingRequestPendingJob (`processPendingIncomingRequestsFromQueue`)
// ============================================================================

/// Drains a monitor's bounded FIFO waiting list in [`IncomingRequestPendingStore`]
/// (`ProcessIncomingRequestIngest.processPendingIncomingRequestsFromQueue`).
#[derive(Debug, Clone)]
pub struct IncomingRequestPendingJob {
    pool: PgPool,
    single_job: IncomingRequestJob,
    pending_store: IncomingRequestPendingStore,
    queue: Arc<dyn MonitorIngestQueueSink>,
    max_requests_per_job: usize,
}

impl IncomingRequestPendingJob {
    pub fn new(
        pool: PgPool,
        single_job: IncomingRequestJob,
        pending_store: IncomingRequestPendingStore,
        queue: Arc<dyn MonitorIngestQueueSink>,
    ) -> Self {
        Self {
            pool,
            single_job,
            pending_store,
            queue,
            max_requests_per_job: DEFAULT_MAX_REQUESTS_PER_JOB,
        }
    }

    /// Overrides the maximum requests evaluated per job (`INCOMING_REQUEST_MAX_REQUESTS_PER_JOB`).
    pub fn with_max_requests_per_job(mut self, max_requests: usize) -> Self {
        self.max_requests_per_job = max_requests.max(1);
        self
    }

    /// Runs one pending-list job at `now`.
    pub async fn run_at(
        &self,
        data: &Value,
        is_final_attempt: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let Some(secret_key_hash) = data
            .get("secretKeyHash")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(IngestError::Dropped(
                "The incoming request job does not say which monitor it is for.".to_string(),
            ));
        };

        let res = self
            .work_through_pending_requests(secret_key_hash, now)
            .await;
        if let Err(ref err) = res {
            if is_final_attempt && matches!(err, IngestError::Retry(_)) {
                self.queue_next_job_later(secret_key_hash).await;
            }
        }
        res
    }

    async fn work_through_pending_requests(
        &self,
        secret_key_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let mut evaluates_every_request: Option<bool> = None;
        let mut tried: usize = 0;
        let mut last_eval: Option<Evaluation> = None;

        while tried < self.max_requests_per_job {
            let oldest = self
                .pending_store
                .peek_oldest(secret_key_hash)
                .await
                .map_err(IngestError::Retry)?;
            let Some(oldest) = oldest else {
                return Ok(last_eval);
            };

            if evaluates_every_request.is_none() && (oldest.waiting > 1 || oldest.skipped.has_any())
            {
                let secret_key = oldest
                    .payload
                    .get("secretKey")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                evaluates_every_request = Some(self.is_every_request_evaluated(secret_key).await?);
            }

            if evaluates_every_request == Some(false) {
                return self.evaluate_newest_request(secret_key_hash, now).await;
            }

            if let Some(eval) = self
                .evaluate_request_in_turn(
                    secret_key_hash,
                    &oldest,
                    evaluates_every_request == Some(true),
                    now,
                )
                .await?
            {
                last_eval = Some(eval);
            }
            tried += 1;
        }

        if self
            .pending_store
            .has_pending(secret_key_hash)
            .await
            .map_err(IngestError::Retry)?
        {
            let next = incoming_request_pending_job(secret_key_hash, Duration::ZERO);
            self.queue
                .enqueue(&next)
                .await
                .map_err(IngestError::Retry)?;
        }

        Ok(last_eval)
    }

    async fn queue_next_job_later(&self, secret_key_hash: &str) {
        let next = incoming_request_pending_job(secret_key_hash, RETRY_WAITING_REQUESTS_AFTER);
        if let Err(err) = self.queue.enqueue(&next).await {
            tracing::error!(
                error = %err,
                "Could not queue the next job for a monitor's waiting incoming requests; they are worked through when its next request arrives."
            );
        }
    }

    /// Whether the monitor for `secret_key` has criteria grouping by a payload field
    /// (`isEveryRequestEvaluated`).
    async fn is_every_request_evaluated(&self, secret_key: &str) -> Result<bool, IngestError> {
        let found = self
            .single_job
            .keys()
            .find_monitor(
                MonitorKeyColumn::IncomingRequest,
                secret_key,
                INCOMING_REQUEST,
            )
            .await
            .map_err(retry)?;
        let Some(monitor) = found else {
            return Ok(false);
        };
        let steps: Option<Value> = sqlx::query_scalar(
            r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor.monitor_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(retry)?
        .flatten();
        Ok(steps.as_ref().is_some_and(steps_configure_grouping))
    }

    async fn evaluate_request_in_turn(
        &self,
        secret_key_hash: &str,
        request: &PendingIncomingRequest,
        say_what_was_skipped: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let skipped = if say_what_was_skipped {
            request.skipped.clone()
        } else {
            SkippedIncomingRequests::default()
        };
        let note = skipped
            .has_any()
            .then(|| to_skipped_incoming_requests_note(&skipped));
        if skipped.has_any() {
            tracing::warn!(
                request_id = %request.request_id,
                over_limit = skipped.over_limit,
                after_failures = skipped.after_failures,
                "Incoming requests skipped before request {}: {} over limit, {} after failing {} times. The monitor's log says so.",
                request.request_id,
                skipped.over_limit,
                skipped.after_failures,
                MAX_ATTEMPTS_PER_REQUEST
            );
        }

        let evaluated = match self
            .single_job
            .apply_one_at(&request.payload, note.as_ref(), now)
            .await
        {
            Ok(eval) => eval,
            Err(err) => {
                self.settle_failed_request(secret_key_hash, request, err, false)
                    .await?;
                return Ok(None);
            }
        };

        self.pending_store
            .remove(secret_key_hash, &request.request_id)
            .await
            .map_err(IngestError::Retry)?;
        if evaluated.is_some() {
            self.pending_store
                .acknowledge_skipped(secret_key_hash, &skipped)
                .await;
        }
        Ok(evaluated)
    }

    async fn evaluate_newest_request(
        &self,
        secret_key_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let newest = self
            .pending_store
            .peek_newest(secret_key_hash)
            .await
            .map_err(IngestError::Retry)?;
        let Some(newest) = newest else {
            return Ok(None);
        };
        if newest.waiting > 1 {
            tracing::debug!(
                "Incoming request {} is its monitor's newest of {}: the older ones are superseded and not evaluated.",
                newest.request_id,
                newest.waiting
            );
        }
        let evaluated = match self
            .single_job
            .apply_one_at(&newest.payload, None, now)
            .await
        {
            Ok(eval) => eval,
            Err(err) => {
                self.settle_failed_request(secret_key_hash, &newest, err, true)
                    .await?;
                return Ok(None);
            }
        };

        self.pending_store
            .remove_through(secret_key_hash, &newest.request_id)
            .await
            .map_err(IngestError::Retry)?;
        self.pending_store
            .acknowledge_skipped(secret_key_hash, &newest.skipped)
            .await;
        Ok(evaluated)
    }

    async fn settle_failed_request(
        &self,
        secret_key_hash: &str,
        request: &PendingIncomingRequest,
        error: IngestError,
        remove_through_on_skip: bool,
    ) -> Result<(), IngestError> {
        if matches!(error, IngestError::Dropped(_)) {
            let newest = self
                .pending_store
                .peek_newest(secret_key_hash)
                .await
                .map_err(IngestError::Retry)?;
            let through_id = newest
                .as_ref()
                .map(|r| r.request_id.as_str())
                .unwrap_or(request.request_id.as_str());
            let _ = self
                .pending_store
                .remove_through(secret_key_hash, through_id)
                .await;
            return Err(error);
        }

        let failures = self
            .pending_store
            .count_failure(secret_key_hash, &request.request_id)
            .await
            .map_err(IngestError::Retry)?;
        if failures >= MAX_ATTEMPTS_PER_REQUEST {
            self.single_job
                .give_up(&request.payload, &error.to_string())
                .await;
            if remove_through_on_skip {
                self.pending_store
                    .remove_through(secret_key_hash, &request.request_id)
                    .await
                    .map_err(IngestError::Retry)?;
                self.pending_store
                    .acknowledge_skipped(secret_key_hash, &request.skipped)
                    .await;
            } else {
                self.pending_store
                    .skip_after_failures(secret_key_hash, &request.request_id)
                    .await
                    .map_err(IngestError::Retry)?;
            }
            return Ok(());
        }

        Err(error)
    }
}

#[async_trait]
impl IngestJob for IncomingRequestPendingJob {
    fn job_name(&self) -> &'static str {
        jobs::INCOMING_REQUEST_PENDING
    }

    async fn apply(&self, data: &Value) -> Result<Option<Evaluation>, IngestError> {
        self.run_at(data, false, Utc::now()).await
    }

    async fn apply_with_context(
        &self,
        data: &Value,
        is_final_attempt: bool,
    ) -> Result<Option<Evaluation>, IngestError> {
        self.run_at(data, is_final_attempt, Utc::now()).await
    }
}

// ============================================================================
// 3. MonitorSweepEvaluationJob (`processMonitorSweepEvaluationFromQueue`)
// ============================================================================

/// Consumer on `MonitorIngest` that processes sweep-dispatched monitor evaluations
/// (`ProcessMonitorSweepEvaluation.ts`), allowing sweeps to fan out horizontally
/// across all worker pods.
#[derive(Debug, Clone)]
pub struct MonitorSweepEvaluationJob {
    evaluator: PgMonitorEvaluator,
    probe_status: Option<Arc<ProbeStatusMonitorEvaluator>>,
}

impl MonitorSweepEvaluationJob {
    pub fn new(evaluator: PgMonitorEvaluator) -> Self {
        Self {
            evaluator,
            probe_status: None,
        }
    }

    /// Attaches [`ProbeStatusMonitorEvaluator`] for `"probe-status"` sweep jobs.
    pub fn with_probe_status(mut self, probe_status: Arc<ProbeStatusMonitorEvaluator>) -> Self {
        self.probe_status = Some(probe_status);
        self
    }

    /// Applies one sweep evaluation payload at `now`.
    pub async fn apply_at(
        &self,
        data: &Value,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let kind = data.get("kind").and_then(Value::as_str).unwrap_or_default();
        let monitor_id = data
            .get("monitorId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| IngestError::Dropped("Invalid monitorId".to_string()))?;
        let project_id = data
            .get("projectId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| IngestError::Dropped("Invalid projectId".to_string()))?;

        match kind {
            "probe-status" => {
                if let Some(ps) = &self.probe_status {
                    let evals = ps.evaluate_monitor(monitor_id, now).await?;
                    Ok(evals.into_iter().next())
                } else {
                    Ok(None)
                }
            }
            "incoming-request" => {
                let mut payload = data
                    .get("payload")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                payload.insert("monitorId".to_string(), object_id_json(monitor_id));
                payload.insert("projectId".to_string(), object_id_json(project_id));
                payload.insert(
                    "onlyCheckForIncomingRequestReceivedAt".to_string(),
                    Value::Bool(true),
                );
                if !payload.contains_key("incomingRequestReceivedAt") {
                    payload.insert(
                        "incomingRequestReceivedAt".to_string(),
                        Value::String(iso_time(to_millisecond(now))),
                    );
                }
                if !payload.contains_key("checkedAt") {
                    payload.insert(
                        "checkedAt".to_string(),
                        Value::String(iso_time(to_millisecond(now))),
                    );
                }
                settle(
                    self.evaluator
                        .evaluate_incoming_request(&Value::Object(payload), None, now)
                        .await,
                )
            }
            "server-monitor" => {
                let payload = data.get("payload").and_then(Value::as_object);
                let received_at = payload
                    .and_then(|p| p.get("requestReceivedAt"))
                    .cloned()
                    .unwrap_or_else(|| Value::String(iso_time(to_millisecond(now))));
                let hostname = payload
                    .and_then(|p| p.get("hostname"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let time_now = payload
                    .and_then(|p| p.get("timeNow"))
                    .cloned()
                    .unwrap_or_else(|| Value::String(iso_time(to_millisecond(now))));
                let req = json!({
                    "monitorId": object_id_json(monitor_id),
                    "projectId": object_id_json(project_id),
                    "onlyCheckRequestReceivedAt": true,
                    "requestReceivedAt": received_at,
                    "hostname": hostname,
                    "timeNow": time_now,
                });
                settle(
                    self.evaluator
                        .evaluate_server_monitor(&req, None, now)
                        .await,
                )
            }
            "incoming-email" => {
                let mut payload = data
                    .get("payload")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                payload.insert("monitorId".to_string(), object_id_json(monitor_id));
                payload.insert("projectId".to_string(), object_id_json(project_id));
                payload.insert(
                    "onlyCheckForIncomingEmailReceivedAt".to_string(),
                    Value::Bool(true),
                );
                if !payload.contains_key("emailReceivedAt") {
                    payload.insert(
                        "emailReceivedAt".to_string(),
                        Value::String(iso_time(to_millisecond(now))),
                    );
                }
                if !payload.contains_key("checkedAt") {
                    payload.insert(
                        "checkedAt".to_string(),
                        Value::String(iso_time(to_millisecond(now))),
                    );
                }
                settle(
                    self.evaluator
                        .evaluate_incoming_email(&Value::Object(payload), None, now)
                        .await,
                )
            }
            other => Err(IngestError::Dropped(format!(
                "Unknown monitor sweep evaluation kind: {other}"
            ))),
        }
    }
}

#[async_trait]
impl IngestJob for MonitorSweepEvaluationJob {
    fn job_name(&self) -> &'static str {
        jobs::MONITOR_SWEEP_EVALUATION
    }

    async fn apply(&self, data: &Value) -> Result<Option<Evaluation>, IngestError> {
        self.apply_at(data, Utc::now()).await
    }

    async fn give_up(&self, data: &Value, error: &str) {
        self.evaluator
            .give_up_check(id_in(data, "monitorId"), error)
            .await;
    }
}

// ============================================================================
// 4. CheckHeartbeat (`IncomingRequestMonitor:CheckHeartbeat`)
// ============================================================================

/// The heartbeat sweep's job (`IncomingRequestMonitor:CheckHeartbeat`).
pub const CHECK_HEARTBEAT: &str = "IncomingRequestMonitor:CheckHeartbeat";

/// How many monitors the sweep reads at a time (`MONITOR_SWEEP_BATCH_SIZE`).
pub const SWEEP_BATCH_SIZE: i64 = 100;

/// How long a sweep holds its lock before renewal (`lockTimeout`).
pub const SWEEP_LOCK_TTL: Duration = Duration::from_secs(60);

/// How often the sweep refreshes its distributed lock lease while running.
pub const SWEEP_LOCK_REFRESH_INTERVAL: Duration = Duration::from_secs(20);

/// How often a monitor's last heartbeat check is written down
/// (`HEARTBEAT_CHECK_STAMP_WRITE_EVERY_SECONDS`).
pub const CHECK_STAMP_WRITE_EVERY: Duration = Duration::from_secs(CHECK_STAMP_WRITE_EVERY_SECONDS);

/// The sweep's lock (`Semaphore.lock` of `monitor-heartbeat-sweep`).
pub fn sweep_lock_key(job_name: &str) -> String {
    format!("mutex:monitor-heartbeat-sweep-{job_name}")
}

/// Fence key for a monitor's last heartbeat check stamp
/// (`MonitorHeartbeatState` namespace `monitor-heartbeat:write-incoming-request-check-{id}`).
pub fn check_stamp_fence_key(monitor_id: Uuid) -> String {
    format!("monitor-heartbeat:write-incoming-request-check-{monitor_id}")
}

/// Whether the monitor's criteria ask when a request was last received
/// (`shouldProcessRequest`).
fn checks_arrivals(steps: &Value) -> bool {
    criteria_of_steps(steps).into_iter().any(|criteria| {
        criteria
            .get("filters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|filter| {
                filter.get("checkOn").and_then(Value::as_str) == Some(check_on::INCOMING_REQUEST)
            })
    })
}

/// An Incoming Request monitor the sweep judges.
#[derive(Debug, Clone)]
struct SweptMonitor {
    monitor_id: Uuid,
    project_id: Uuid,
    steps: Value,
    as_received: Option<Value>,
    created_at: DateTime<Utc>,
    /// Its URL key, as stored (encrypted or plaintext).
    stored_key: Option<String>,
    /// Its current status ID (`currentMonitorStatusId`).
    current_status_id: Option<Uuid>,
}

/// The heartbeat sweep (`IncomingRequestMonitor:CheckHeartbeat`):
/// - renews its 60s distributed lock while running so large fleets never cut off at 60s;
/// - batches `"incomingRequestMonitorHeartbeatCheckedAt"` write fencing;
/// - tracks and merges edge arrival timestamps via [`IncomingRequestReceivedAtStore::track_batch`];
/// - skips unchanged fresh monitors via [`MonitorHeartbeatState::can_skip_evaluation_batch`];
/// - skips monitors within arrival-store restart grace (`getKeepingSince`) or receiving-outage grace;
/// - bulk-dispatches due monitors onto `MonitorIngest` (`jobs::MONITOR_SWEEP_EVALUATION`)
///   unless `MONITOR_SWEEP_INLINE_ONLY=true` (with automatic inline fallback on queue failure).
#[derive(Clone)]
pub struct CheckHeartbeat {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
    /// Heartbeat state used for batched write fences & evaluation skipping.
    heartbeat_state: MonitorHeartbeatState,
    /// Where the sweep's lock is taken.
    lock: Arc<dyn DistributedLock>,
    /// Background lock lease renewer so sweeps run past 60s without losing their lock.
    lock_renewer: Option<Arc<dyn LockLeaseRenewer>>,
    /// Where each swept monitor's key is told to the endpoint, and the secrets keys are encrypted under.
    known_keys: Option<(KnownKeys, KeySecrets)>,
    /// Edge arrival timestamp store (`IncomingRequestReceivedAtStore`).
    received_at_store: Option<IncomingRequestReceivedAtStore>,
    /// Optional `MonitorIngest` queue sink for horizontal sweep fan-out.
    sweep_queue: Option<Arc<dyn MonitorIngestQueueSink>>,
    /// When `true` (`MONITOR_SWEEP_INLINE_ONLY=true`), evaluate inline instead of dispatching to queue.
    inline_only: bool,
    /// Concurrency limit for inline evaluations (`MONITOR_SWEEP_CONCURRENCY`, default 10).
    inline_concurrency: usize,
}

impl fmt::Debug for CheckHeartbeat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CheckHeartbeat")
            .field("inline_only", &self.inline_only)
            .field("has_sweep_queue", &self.sweep_queue.is_some())
            .field("has_received_at_store", &self.received_at_store.is_some())
            .finish_non_exhaustive()
    }
}

/// Puts the monitor jobs this crate runs on the worker's executors:
/// [`CheckHeartbeat`].
pub fn register_executors(registry: &mut DomainExecutorRegistry, heartbeat: CheckHeartbeat) {
    registry.register_job(CHECK_HEARTBEAT, Arc::new(heartbeat));
}

/// The enabled Incoming Request monitors of active projects after `after`,
/// by id (`runMonitorSweep`'s page).
const SWEEP_PAGE_SQL: &str = r#"
    SELECT m."_id", m."projectId", m."monitorSteps", m."createdAt",
           m."incomingMonitorRequestAsReceived"::text AS "asReceived",
           m."incomingRequestSecretKey", m."currentMonitorStatusId"
    FROM "Monitor" m
    JOIN "Project" p ON p."_id" = m."projectId"
    WHERE m."monitorType" = $1
      AND m."isArchived" = false
      AND m."disableActiveMonitoring" = false
      AND m."disableActiveMonitoringBecauseOfManualIncident" = false
      AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
      AND m."deletedAt" IS NULL
      AND p."deletedAt" IS NULL
      AND p."isBlocked" = false
      AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
      AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))
      AND ($3::uuid IS NULL OR m."_id" > $3)
    ORDER BY m."_id" ASC
    LIMIT $4"#;

/// What one sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepOutcome {
    /// Whether another sweep held the lock, so this one did nothing.
    pub skipped: bool,
    /// The monitors judged inline or dispatched to `MonitorIngest`.
    pub judged: u64,
    /// Of [`Self::judged`], how many were bulk-dispatched onto `MonitorIngest`.
    pub dispatched_to_queue: u64,
}

impl CheckHeartbeat {
    /// Reads monitors from `pool`, judges them through `evaluator`, fences
    /// the check stamps in `cache` and takes the sweep's lock on `lock`.
    pub fn new(
        pool: PgPool,
        evaluator: PgMonitorEvaluator,
        cache: Arc<dyn CacheBackend>,
        lock: Arc<dyn DistributedLock>,
    ) -> Self {
        let heartbeat_state = evaluator
            .heartbeat_state()
            .cloned()
            .unwrap_or_else(|| MonitorHeartbeatState::with_cache(Arc::clone(&cache)));
        let lock_renewer: Option<Arc<dyn LockLeaseRenewer>> =
            evaluator.lock_renewer().or_else(|| {
                lock.supports_extend().then(|| {
                    Arc::new(DistributedLockRenewer::new(Arc::clone(&lock)))
                        as Arc<dyn LockLeaseRenewer>
                })
            });
        Self {
            pool,
            evaluator,
            heartbeat_state,
            lock,
            lock_renewer,
            known_keys: None,
            received_at_store: None,
            sweep_queue: None,
            inline_only: false,
            inline_concurrency: MONITOR_SWEEP_CONCURRENCY,
        }
    }

    /// Tells the endpoint every swept monitor's key in `known_keys`
    /// (`IncomingRequestKnownKeyStore.rememberBatch`).
    pub fn with_known_keys(mut self, known_keys: KnownKeys, secrets: KeySecrets) -> Self {
        self.known_keys = Some((known_keys, secrets));
        self
    }

    /// Attaches [`IncomingRequestReceivedAtStore`] so the sweep reads edge arrivals via
    /// pipelined `track_batch` and honors `get_keeping_since` restart grace.
    pub fn with_received_at_store(mut self, store: IncomingRequestReceivedAtStore) -> Self {
        self.received_at_store = Some(store);
        self
    }

    /// Attaches a `MonitorIngest` queue sink so due monitors fan out horizontally across
    /// all worker pods (`addMonitorSweepEvaluationJobsBulk`).
    pub fn with_sweep_queue(mut self, queue: Arc<dyn MonitorIngestQueueSink>) -> Self {
        self.sweep_queue = Some(queue);
        self
    }

    /// Controls `MONITOR_SWEEP_INLINE_ONLY`: when `true`, skips queue fan-out and evaluates
    /// inline with bounded concurrency [`MONITOR_SWEEP_CONCURRENCY`].
    pub fn with_inline_only(mut self, inline_only: bool) -> Self {
        self.inline_only = inline_only;
        self
    }

    /// Sets the concurrency bound used for inline evaluations (clamped to >= 1).
    pub fn with_inline_concurrency(mut self, concurrency: usize) -> Self {
        self.inline_concurrency = concurrency.max(1);
        self
    }

    /// Overrides the sweep lock lease renewer (for tests or Valkey-backed renewal).
    pub fn with_lock_renewer(mut self, renewer: Arc<dyn LockLeaseRenewer>) -> Self {
        self.lock_renewer = Some(renewer);
        self
    }

    fn should_dispatch_to_queue(&self) -> bool {
        !self.inline_only && self.sweep_queue.is_some()
    }

    /// One sweep, started at `now`: acquires the sweep lock, starts background lease
    /// renewal so large fleets finish cleanly past 60s, and stops early only if the lock
    /// is lost or `ctx.deadline` passes.
    pub async fn sweep(
        &self,
        ctx: &WorkerJobContext,
        now: DateTime<Utc>,
    ) -> Result<SweepOutcome, HandlerError> {
        let key = sweep_lock_key(CHECK_HEARTBEAT);
        let lease = match self.lock.acquire(&key, SWEEP_LOCK_TTL).await {
            Ok(Some(lease)) => lease,
            Ok(None) => {
                tracing::debug!(
                    "{CHECK_HEARTBEAT}: skipping tick because another sweep is running"
                );
                return Ok(SweepOutcome {
                    skipped: true,
                    judged: 0,
                    dispatched_to_queue: 0,
                });
            }
            Err(error) => {
                return Err(HandlerError::Failed(format!(
                    "{CHECK_HEARTBEAT} could not take the sweep lock: {error}"
                )));
            }
        };
        let guard = EvaluationLockGuard::start(
            Arc::clone(&self.lock),
            lease,
            SWEEP_LOCK_TTL,
            SWEEP_LOCK_REFRESH_INTERVAL,
            self.lock_renewer.clone(),
        );
        let started = Instant::now();
        let clock = SweepClock {
            started,
            now,
            deadline: &ctx.deadline,
            guard: &guard,
            has_renewer: self.lock_renewer.is_some(),
        };
        let swept = self.sweep_pages(ctx, &clock).await;
        guard.release().await;
        swept.map(|(judged, dispatched_to_queue)| SweepOutcome {
            skipped: false,
            judged,
            dispatched_to_queue,
        })
    }

    async fn sweep_pages(
        &self,
        ctx: &WorkerJobContext,
        clock: &SweepClock<'_>,
    ) -> Result<(u64, u64), HandlerError> {
        let statuses: Vec<String> = ACTIVE_SUBSCRIPTION_STATUSES
            .iter()
            .map(ToString::to_string)
            .collect();
        let failed =
            |error: sqlx::Error| HandlerError::Failed(format!("{CHECK_HEARTBEAT}: {error}"));
        let mut cursor: Option<Uuid> = None;
        let mut judged = 0u64;
        let mut dispatched = 0u64;
        while clock.is_acquired() {
            let rows = sqlx::query(SWEEP_PAGE_SQL)
                .bind(INCOMING_REQUEST)
                .bind(&statuses)
                .bind(cursor)
                .bind(SWEEP_BATCH_SIZE)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
            let page = rows
                .iter()
                .map(|row| {
                    Ok(SweptMonitor {
                        monitor_id: row.try_get("_id")?,
                        project_id: row.try_get("projectId")?,
                        steps: steps_of_row(row)?,
                        as_received: row
                            .try_get::<Option<String>, _>("asReceived")?
                            .as_deref()
                            .and_then(from_kept_text),
                        created_at: row.try_get("createdAt")?,
                        stored_key: row.try_get("incomingRequestSecretKey")?,
                        current_status_id: row.try_get("currentMonitorStatusId")?,
                    })
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()
                .map_err(failed)?;
            let Some(last) = page.last() else {
                break;
            };
            cursor = Some(last.monitor_id);
            self.remember_keys(&page, clock).await;
            let (page_judged, page_dispatched) = self.check_page(ctx, &page, clock).await;
            judged += page_judged;
            dispatched += page_dispatched;
            if rows.len() < SWEEP_BATCH_SIZE as usize {
                break;
            }
        }
        Ok((judged, dispatched))
    }

    /// Reveals a swept monitor's stored secret key when key secrets are configured.
    fn reveal_key(&self, monitor: &SweptMonitor) -> Option<String> {
        let stored = monitor.stored_key.as_deref()?;
        if let Some((_, secrets)) = &self.known_keys {
            secrets.reveal(stored)
        } else {
            Some(stored.to_string())
        }
    }

    /// Every monitor's key on the page, as one the endpoint knows, while
    /// the sweep still holds its lock.
    async fn remember_keys(&self, page: &[SweptMonitor], clock: &SweepClock<'_>) {
        let Some((known_keys, secrets)) = self.known_keys.as_ref().filter(|_| clock.is_acquired())
        else {
            return;
        };
        let revealed: Vec<String> = page
            .iter()
            .filter_map(|monitor| monitor.stored_key.as_deref())
            .filter_map(|stored| secrets.reveal(stored))
            .collect();
        let keys: Vec<&str> = revealed.iter().map(String::as_str).collect();
        known_keys.remember(&keys).await;
    }

    async fn stamp_heartbeat_checks(
        &self,
        ctx: &WorkerJobContext,
        with_steps: &[&SweptMonitor],
        clock: &SweepClock<'_>,
    ) -> HashSet<Uuid> {
        let all_ids: Vec<Uuid> = with_steps.iter().map(|m| m.monitor_id).collect();
        let writes_due = self
            .heartbeat_state
            .get_writes_due_batch(&all_ids, HeartbeatWrite::IncomingRequestCheck)
            .await;

        let to_stamp: Vec<&SweptMonitor> = with_steps
            .iter()
            .copied()
            .filter(|m| writes_due.contains(&m.monitor_id))
            .collect();

        let mut failed_stamps: HashSet<Uuid> = HashSet::new();
        let mut stamped_ids: Vec<Uuid> = Vec::new();
        if !to_stamp.is_empty() && clock.is_acquired() {
            let mut writes = BatchCount::default();
            let sem = Arc::new(Semaphore::new(MONITOR_SWEEP_CONCURRENCY));
            let mut handles = Vec::with_capacity(to_stamp.len());
            for monitor in to_stamp {
                if !clock.is_acquired() {
                    break;
                }
                let Ok(permit) = Arc::clone(&sem).acquire_owned().await else {
                    break;
                };
                let pool = self.pool.clone();
                let monitor_id = monitor.monitor_id;
                let stamp_at = clock.now();
                handles.push(tokio::spawn(async move {
                    let _permit = permit;
                    let res = sqlx::query(
                        r#"UPDATE "Monitor"
                           SET "incomingRequestMonitorHeartbeatCheckedAt" = $2,
                               "updatedAt" = CURRENT_TIMESTAMP
                           WHERE "_id" = $1"#,
                    )
                    .bind(monitor_id)
                    .bind(stamp_at)
                    .execute(&pool)
                    .await;
                    (monitor_id, res)
                }));
            }
            for handle in handles {
                match handle.await {
                    Ok((monitor_id, Ok(_))) => {
                        writes.done += 1;
                        stamped_ids.push(monitor_id);
                    }
                    Ok((monitor_id, Err(error))) => {
                        tracing::error!(
                            %error,
                            "Error while processing incoming request monitor: {monitor_id}"
                        );
                        failed_stamps.insert(monitor_id);
                        writes.fail(error.to_string());
                    }
                    Err(join_err) => {
                        writes.fail(join_err.to_string());
                    }
                }
            }
            writes.report(ctx, "status check time writes");
            if !stamped_ids.is_empty() {
                self.heartbeat_state
                    .mark_written_batch(
                        &stamped_ids,
                        HeartbeatWrite::IncomingRequestCheck,
                        CHECK_STAMP_WRITE_EVERY_SECONDS,
                    )
                    .await;
            }
        }
        failed_stamps
    }

    async fn dispatch_or_evaluate_candidates(
        &self,
        ctx: &WorkerJobContext,
        due_candidates: Vec<(&SweptMonitor, Value)>,
        checked_at: DateTime<Utc>,
        clock: &SweepClock<'_>,
    ) -> (u64, u64) {
        // Horizontal bulk fan-out to MonitorIngest (unless MONITOR_SWEEP_INLINE_ONLY=true).
        if self.should_dispatch_to_queue() {
            if let Some(queue) = &self.sweep_queue {
                let jobs: Vec<EnqueueJob> = due_candidates
                    .iter()
                    .map(|(monitor, request)| {
                        monitor_sweep_evaluation_job(
                            "incoming-request",
                            monitor.monitor_id,
                            monitor.project_id,
                            request.clone(),
                        )
                    })
                    .collect();
                let mut ok = true;
                for chunk in jobs.chunks(SWEEP_BULK_CHUNK_SIZE) {
                    if let Err(err) = queue.enqueue_many(chunk).await {
                        tracing::error!(
                            error = %err,
                            count = due_candidates.len(),
                            "IncomingRequestMonitor:CheckHeartbeat failed to bulk-enqueue {} monitor evaluations; falling back to inline evaluation.",
                            due_candidates.len()
                        );
                        ok = false;
                        break;
                    }
                }
                if ok {
                    let count = due_candidates.len() as u64;
                    return (count, count);
                }
            }
        }

        // Inline bounded-concurrency fallback (MONITOR_SWEEP_CONCURRENCY = 10).
        if self.inline_concurrency <= 1 {
            let mut judgements = BatchCount::default();
            for (monitor, request) in due_candidates {
                if !clock.is_acquired() {
                    break;
                }
                match self
                    .evaluator
                    .evaluate_incoming_request(&request, None, checked_at)
                    .await
                    .map_err(IngestError::from)
                {
                    Ok(_) => judgements.done += 1,
                    Err(IngestError::Retry(error)) => {
                        tracing::error!(
                            "Error while processing incoming request monitor: {}: {error}",
                            monitor.monitor_id
                        );
                        judgements.fail(error);
                    }
                    Err(IngestError::Dropped(reason)) => {
                        tracing::debug!(
                            "Incoming request monitor {} was not judged: {reason}",
                            monitor.monitor_id
                        );
                        judgements.done += 1;
                    }
                }
            }
            let judged = judgements.done;
            judgements.report(ctx, "monitors");
            return (judged, 0);
        }

        let sem = Arc::new(Semaphore::new(self.inline_concurrency));
        let mut handles = Vec::with_capacity(due_candidates.len());
        for (monitor, request) in due_candidates {
            if !clock.is_acquired() {
                break;
            }
            let Ok(permit) = Arc::clone(&sem).acquire_owned().await else {
                break;
            };
            let evaluator = self.evaluator.clone();
            let monitor_id = monitor.monitor_id;
            handles.push(tokio::spawn(async move {
                let _permit = permit;
                let res = evaluator
                    .evaluate_incoming_request(&request, None, checked_at)
                    .await;
                (monitor_id, res)
            }));
        }

        let mut judgements = BatchCount::default();
        for handle in handles {
            match handle.await {
                Ok((monitor_id, judged)) => match judged.map_err(IngestError::from) {
                    Ok(_) => judgements.done += 1,
                    Err(IngestError::Retry(error)) => {
                        tracing::error!(
                            "Error while processing incoming request monitor: {monitor_id}: {error}"
                        );
                        judgements.fail(error);
                    }
                    Err(IngestError::Dropped(reason)) => {
                        tracing::debug!(
                            "Incoming request monitor {monitor_id} was not judged: {reason}"
                        );
                        judgements.done += 1;
                    }
                },
                Err(join_err) => judgements.fail(join_err.to_string()),
            }
        }
        let judged = judgements.done;
        judgements.report(ctx, "monitors");
        (judged, 0)
    }

    /// `checkHeartbeatPage`: exact Node order —
    /// 1. batched check-stamp write fencing (`getWritesDueBatch` -> bounded concurrent PG writes -> `markWrittenBatch`),
    /// 2. filter to monitors whose criteria check `Incoming Request`,
    /// 3. pipelined `IncomingRequestReceivedAtStore::track_batch` + `get_keeping_since`,
    /// 4. pipelined `MonitorHeartbeatState::can_skip_evaluation_batch`,
    /// 5. arrival-store restart grace & `ReceivingCoverage` outage grace,
    /// 6. bulk-dispatch to `MonitorIngest` (or bounded concurrent inline fallback).
    async fn check_page(
        &self,
        ctx: &WorkerJobContext,
        page: &[SweptMonitor],
        clock: &SweepClock<'_>,
    ) -> (u64, u64) {
        let with_steps: Vec<&SweptMonitor> = page
            .iter()
            .filter(|monitor| truthy(Some(&monitor.steps)))
            .collect();
        if with_steps.is_empty() || !clock.is_acquired() {
            return (0, 0);
        }

        // 1. Batched check-stamp write fence check (single MGET).
        let failed_stamps = self.stamp_heartbeat_checks(ctx, &with_steps, clock).await;

        if !clock.is_acquired() {
            return (0, 0);
        }

        // 2. Eligible monitors (stamp succeeded and criteria check Incoming Request).
        let eligible: Vec<&SweptMonitor> = with_steps
            .into_iter()
            .filter(|m| !failed_stamps.contains(&m.monitor_id) && checks_arrivals(&m.steps))
            .collect();
        if eligible.is_empty() {
            return (0, 0);
        }

        // 3. Pipelined latest arrival tracking (IncomingRequestReceivedAtStore + MonitorHeartbeatState).
        let hb_arrivals = self
            .heartbeat_state
            .get_latest_arrivals(
                HeartbeatArrivalKind::IncomingRequest,
                &eligible.iter().map(|m| m.monitor_id).collect::<Vec<_>>(),
            )
            .await;

        let track_inputs: Vec<(Option<String>, DateTime<Utc>)> = eligible
            .iter()
            .map(|monitor| {
                let stored = stored_received_at(monitor)
                    .or_else(|| hb_arrivals.get(&monitor.monitor_id).copied())
                    .unwrap_or(monitor.created_at);
                let merged = match hb_arrivals.get(&monitor.monitor_id).copied() {
                    Some(hb_ts) if hb_ts > stored => hb_ts,
                    _ => stored,
                };
                (self.reveal_key(monitor), merged)
            })
            .collect();

        let latest_arrivals: Vec<DateTime<Utc>> = match &self.received_at_store {
            Some(store) => store.track_batch(&track_inputs).await,
            None => track_inputs.iter().map(|(_, at)| *at).collect(),
        };

        let checked_at = to_millisecond(clock.now());
        let keeping_since = match &self.received_at_store {
            Some(store) => store.get_keeping_since(checked_at).await,
            None => None,
        };

        let candidates: Vec<(&SweptMonitor, Value, DateTime<Utc>)> = eligible
            .into_iter()
            .zip(latest_arrivals)
            .map(|(monitor, latest_received)| {
                let (request, effective_received_at) =
                    heartbeat_request(monitor, Some(latest_received), checked_at);
                (monitor, request, effective_received_at)
            })
            .collect();

        // 4. Pipelined skip check (MonitorHeartbeatState.canSkipEvaluationBatch).
        let status_strings: Vec<Option<String>> = candidates
            .iter()
            .map(|(m, _, _)| m.current_status_id.map(|id| id.to_string()))
            .collect();
        let skip_inputs: Vec<(HeartbeatEvaluation<'_>, DateTime<Utc>)> = candidates
            .iter()
            .zip(status_strings.iter())
            .map(|((monitor, _, effective_received_at), status_str)| {
                (
                    HeartbeatEvaluation {
                        kind: HeartbeatKind::IncomingRequest,
                        monitor_id: monitor.monitor_id,
                        received_at: Some(*effective_received_at),
                        monitor_steps: &monitor.steps,
                        monitor_status_id: status_str.as_deref(),
                    },
                    checked_at,
                )
            })
            .collect();
        let skippable_ids = self
            .heartbeat_state
            .can_skip_evaluation_batch(HeartbeatKind::IncomingRequest, &skip_inputs)
            .await;

        // 5. Filter out skippable, arrival-store grace, and receiving-outage grace monitors.
        let mut silence_cutoffs: HashMap<i64, DateTime<Utc>> = HashMap::new();
        let mut due_candidates: Vec<(&SweptMonitor, Value)> = Vec::new();

        for (monitor, request, effective_received_at) in candidates {
            if skippable_ids.contains(&monitor.monitor_id) {
                tracing::debug!(
                    "Incoming request monitor {}: its latest request was evaluated and no heartbeat window has passed since. Skipping.",
                    monitor.monitor_id
                );
                continue;
            }
            if is_within_arrival_store_grace(
                &monitor.steps,
                effective_received_at,
                checked_at,
                keeping_since,
            ) {
                tracing::debug!(
                    "Incoming request monitor {}: the arrival store has kept arrivals for less than its heartbeat window, and none from it. Skipping.",
                    monitor.monitor_id
                );
                continue;
            }
            if let Some(coverage) = self.evaluator.receiving_coverage() {
                let window_minutes = shortest_heartbeat_window_minutes(&monitor.steps);
                let cutoff = match silence_cutoffs.get(&window_minutes).copied() {
                    Some(c) => c,
                    None => {
                        let c = coverage
                            .get_silence_cutoff(window_minutes, checked_at)
                            .await;
                        silence_cutoffs.insert(window_minutes, c);
                        c
                    }
                };
                let wall_cutoff = checked_at - ChronoDuration::minutes(window_minutes);
                if cutoff < wall_cutoff && effective_received_at > cutoff {
                    tracing::debug!(
                        "Incoming request monitor {}: within OneUptime receiving-outage grace window. Skipping.",
                        monitor.monitor_id
                    );
                    continue;
                }
            }
            due_candidates.push((monitor, request));
        }

        if due_candidates.is_empty() || !clock.is_acquired() {
            return (0, 0);
        }

        // 6. Horizontal bulk fan-out to MonitorIngest (unless MONITOR_SWEEP_INLINE_ONLY=true).
        self.dispatch_or_evaluate_candidates(ctx, due_candidates, checked_at, clock)
            .await
    }
}

/// Whether the arrival store has not kept arrivals long enough to judge a monitor silent
/// (`CheckHeartbeat.isWithinArrivalStoreGrace`).
pub fn is_within_arrival_store_grace(
    monitor_steps: &Value,
    received_at: DateTime<Utc>,
    checked_at: DateTime<Utc>,
    keeping_since: Option<DateTime<Utc>>,
) -> bool {
    let Some(keeping_since) = keeping_since else {
        return false;
    };
    if received_at >= keeping_since {
        return false;
    }
    let window_ms = shortest_heartbeat_window_minutes(monitor_steps).saturating_mul(60_000);
    let grace_ms = window_ms.min(TELEMETRY_EVALUATION_MAX_DEFERRAL_MS);
    checked_at.timestamp_millis() - keeping_since.timestamp_millis() < grace_ms
}

/// When a sweep started, and whether it still holds its lock.
struct SweepClock<'a> {
    started: Instant,
    now: DateTime<Utc>,
    deadline: &'a JobDeadline,
    guard: &'a EvaluationLockGuard,
    has_renewer: bool,
}

impl SweepClock<'_> {
    /// Whether the sweep still holds its lock (`mutex.isAcquired`) and its
    /// run's deadline has not passed. When a lease renewer is running, relies on
    /// `guard.is_lost()` rather than cutting off at 60s.
    fn is_acquired(&self) -> bool {
        if self.deadline.has_passed() || self.guard.is_lost() {
            return false;
        }
        self.has_renewer || self.started.elapsed() < SWEEP_LOCK_TTL
    }

    /// The time now, as the sweep's start and how long it has taken since.
    fn now(&self) -> DateTime<Utc> {
        let elapsed = ChronoDuration::from_std(self.started.elapsed()).unwrap_or_default();
        self.now + elapsed
    }
}

/// What came of a batch of a page's monitors, as the run's report counts it
/// (`forEachWithConcurrency`'s partial).
#[derive(Debug, Default)]
struct BatchCount {
    failed: u64,
    done: u64,
    first_error: Option<String>,
}

impl BatchCount {
    fn fail(&mut self, error: String) {
        self.failed += 1;
        self.first_error.get_or_insert(error);
    }

    /// Tells the run's report, when anything was tried.
    fn report(self, ctx: &WorkerJobContext, what: &str) {
        if self.failed > 0 || self.done > 0 {
            ctx.report
                .partial(what, self.failed, self.done, self.first_error);
        }
    }
}

/// Default heartbeat grace window in minutes when no positive threshold is found
/// (`DEFAULT_HEARTBEAT_GRACE_WINDOW_MINUTES`).
const DEFAULT_HEARTBEAT_GRACE_WINDOW_MINUTES: i64 = 1;

/// Returns the shortest positive heartbeat window in minutes across all
/// `Incoming Request` time filters in `steps` (`getShortestHeartbeatWindowMinutes`).
pub fn shortest_heartbeat_window_minutes(steps: &Value) -> i64 {
    let mut shortest: Option<i64> = None;
    for criteria in criteria_of_steps(steps) {
        let Some(filters) = criteria.get("filters").and_then(Value::as_array) else {
            continue;
        };
        for filter in filters {
            if filter.get("checkOn").and_then(Value::as_str) != Some(check_on::INCOMING_REQUEST) {
                continue;
            }
            let ft = filter.get("filterType").and_then(Value::as_str);
            if ft != Some(filter_type::NOT_RECEIVED_IN_MINUTES)
                && ft != Some(filter_type::RECEIVED_IN_MINUTES)
            {
                continue;
            }
            let parsed = match filter.get("value") {
                Some(Value::Number(n)) => n
                    .as_i64()
                    .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)),
                Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
                _ => None,
            };
            if let Some(mins) = parsed.filter(|&m| m > 0) {
                let mins = mins.min(MAX_MONITOR_WINDOW_MINUTES);
                shortest = Some(shortest.map_or(mins, |cur| cur.min(mins)));
            }
        }
    }
    shortest.unwrap_or(DEFAULT_HEARTBEAT_GRACE_WINDOW_MINUTES)
}

fn stored_received_at(monitor: &SweptMonitor) -> Option<DateTime<Utc>> {
    monitor
        .as_received
        .as_ref()
        .and_then(|v| v.get("incomingRequestReceivedAt"))
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// The request a monitor is judged on by the sweep: its latest, as it
/// arrived, with when it arrived (merging any newer arrival from
/// `IncomingRequestReceivedAtStore` / `MonitorHeartbeatState`, or when the
/// monitor was made when none did) as of `checked_at`, checked only for when
/// it was received.
fn heartbeat_request(
    monitor: &SweptMonitor,
    live_arrival: Option<DateTime<Utc>>,
    checked_at: DateTime<Utc>,
) -> (Value, DateTime<Utc>) {
    let mut request: Map<String, Value> = monitor
        .as_received
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let stored = stored_received_at(monitor);
    let latest_received = match (stored, live_arrival) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => monitor.created_at,
    };
    let received_at = to_millisecond(IncomingRequestReceivedAtStore::get_received_at_as_of(
        latest_received,
        checked_at,
    ));
    request.insert(
        "incomingRequestReceivedAt".to_string(),
        Value::String(iso_time(received_at)),
    );
    request.insert(
        "onlyCheckForIncomingRequestReceivedAt".to_string(),
        Value::Bool(true),
    );
    request.insert("monitorId".to_string(), object_id_json(monitor.monitor_id));
    request.insert("projectId".to_string(), object_id_json(monitor.project_id));
    request.insert("checkedAt".to_string(), Value::String(iso_time(checked_at)));
    (Value::Object(request), received_at)
}

#[async_trait]
impl DomainJobExecutor for CheckHeartbeat {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let outcome = self.sweep(ctx, Utc::now()).await?;
        let summary = if outcome.skipped {
            format!("{CHECK_HEARTBEAT}: another sweep was running")
        } else if outcome.dispatched_to_queue > 0 {
            format!(
                "{CHECK_HEARTBEAT}: {} monitors dispatched to MonitorIngest",
                outcome.dispatched_to_queue
            )
        } else {
            format!("{CHECK_HEARTBEAT}: {} monitors judged", outcome.judged)
        };
        Ok(JobExecutionResult {
            records_processed: outcome.judged,
            summary,
        })
    }
}
