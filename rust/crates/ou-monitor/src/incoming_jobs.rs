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
use crate::evaluator::{id_in, refusals, Evaluation, EvaluationError, PgMonitorEvaluator};
use crate::grouping::steps_configure_grouping;
use crate::heartbeat_state::{
    HeartbeatArrivalKind, HeartbeatEvaluation, HeartbeatKind, HeartbeatWrite,
    MonitorHeartbeatState, CHECK_STAMP_WRITE_EVERY_SECONDS,
};
use crate::incoming_request::{
    iso_time, object_id_json, redact_monitor_secret, redact_monitor_secret_in_order,
    to_millisecond, IncomingMonitorRequest, IncomingRequestJobData, INCOMING_REQUEST,
};
use crate::incoming_request_stores::{
    IncomingRequestLatestPayloadStore, IncomingRequestPendingStore, IncomingRequestReceivedAtStore,
    PendingIncomingRequest, SkippedIncomingRequests, DEFAULT_MAX_REQUESTS_PER_JOB,
};
use crate::incoming_secrets::SecretGate;
use crate::infra_scoping::MAX_MONITOR_WINDOW_MINUTES;
use crate::ingest_jobs::{incoming_request_pending_job, jobs, IngestError, IngestJob};
use crate::json::truthy;
use crate::lock_renewal::LockLeaseRenewer;
use crate::monitor_keys::{KeySecrets, MonitorKeyColumn, MonitorKeys, MonitorOfKey, PresentedKey};
use crate::monitor_sweep::{
    cut_where_steps_are_large, hold_sweep_lock, next_page_size, sweep_lock_renewer, BatchCount,
    DueMonitor, SweepClock, SweepJudges,
};
pub use crate::monitor_sweep::{
    sweep_lock_key, MONITOR_SWEEP_CONCURRENCY, SWEEP_BATCH_SIZE, SWEEP_LOCK_REFRESH_INTERVAL,
    SWEEP_LOCK_TTL,
};
use crate::probe_store::ACTIVE_SUBSCRIPTION_STATUSES;
use crate::records::{criteria_of_steps, steps_of_row, MessageKey};
use crate::requests_at_once::{read_with_steps, Room, LENGTH_OF_STEPS, STEPS_UP_TO};
use crate::telemetry_monitor::ProbeStatusMonitorEvaluator;
use crate::waiting_messages::{id_of_message, MessagePlace};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, DistributedLock};
use ou_db_pg::one_of_many;
use ou_jobs::{EnqueueJob, JobError, PgJobQueue};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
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

/// How soon a monitor's waiting requests are looked at again while one that came before them could
/// not be judged for now ([`crate::waiting_messages`]).
const LOOKS_AGAIN_AFTER: Duration = Duration::from_secs(5);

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

fn dropped(message: &str) -> IngestError {
    IngestError::Dropped(message.to_string())
}

fn retry(error: sqlx::Error) -> IngestError {
    let words = format!("The monitor's tables could not be read: {error}");
    IngestError::of_database(&error, words)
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

/// How a request comes to be judged.
#[derive(Debug, Clone, Copy, Default)]
struct Judging<'a> {
    /// The request's own name. One without is told from others by all it says.
    id: Option<&'a str>,
    /// Whether it could not be judged when it came: it is judged as of then.
    is_late: bool,
    /// The requests skipped before it, which the monitor's log is to say.
    skipped: Option<&'a SkippedIncomingRequestsNote>,
}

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
        self.judge(data, Judging::default(), now).await
    }

    async fn judge(
        &self,
        data: &Value,
        judging: Judging<'_>,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let job = IncomingRequestJobData::read(data).map_err(dropped)?;
        // One that does not say when it came is like the same request sent again.
        let id = match judging.id {
            None if job.ingestion_timestamp.is_some() => Some(id_of_message(&job.secret_key, data)),
            _ => None,
        };
        let judging = Judging {
            id: judging.id.or(id.as_deref()),
            ..judging
        };

        if let Some(ref coalesced_id) = job.coalesced_payload_id {
            let Some(latest_store) = &self.latest_payload_store else {
                return self.judge_one(job, judging, now).await;
            };
            let latest = latest_store
                .get_latest(&job.secret_key)
                .await
                .map_err(IngestError::Retry)?;
            let Some(mut latest) = latest else {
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
            let of_latest = Judging {
                id: Some(&latest.payload_id),
                ..judging
            };
            let result = match IncomingRequestJobData::take(&mut latest.payload) {
                Ok(latest) => self.judge_one(latest, of_latest, now).await,
                Err(message) => Err(dropped(message)),
            };
            if matches!(result, Ok(_) | Err(IngestError::Dropped(_))) {
                latest_store
                    .clear_if_unchanged(&job.secret_key, &latest.payload_id)
                    .await;
            }
            return result;
        }

        self.judge_one(job, judging, now).await
    }

    /// Judges one request at `now`: `Ok(None)` when it is refused by its project's secret policy,
    /// or kept and listed as not evaluated for a paused monitor.
    async fn judge_one(
        &self,
        job: IncomingRequestJobData,
        judging: Judging<'_>,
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

        let initial_received = job.received_at(now);
        // A criteria of what was received in the last minutes is met by one that came just then,
        // however long it had to wait for its evaluation.
        let checked_at = if judging.is_late {
            initial_received
        } else {
            to_millisecond(now)
        };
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
            request_method: job.http_method(),
            received_at,
            checked_at,
            received_via_probe_id: job.received_via_probe(),
            answered_verification: job.answered_verification(),
            request_body: job
                .request_body
                .map(|body| redact_monitor_secret_in_order(body, &job.secret_key)),
        };
        let presented = PresentedKey {
            column,
            key: &job.secret_key,
            secrets: self.keys.secrets(),
        };
        let message = judging.id.map(|id| MessageKey::of(&job.secret_key, id));
        let evaluated = self
            .evaluator
            .of_message(message)
            .evaluate_incoming_request_with_options(
                &request.into_json(),
                Some(presented),
                judging.skipped,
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

    fn waits_in(&self, data: &Value) -> Option<MessagePlace> {
        let key = data.get("secretKey").and_then(Value::as_str)?;
        self.place_of(key, id_of_message(key, data))
    }

    async fn project_of(&self, data: &Value) -> Option<Uuid> {
        let found = self.monitor_of(data).await.ok().flatten();
        found.map(|found| found.project_id)
    }

    async fn judge_again(&self, data: &Value, id: &str) -> Result<Option<Evaluation>, IngestError> {
        let judging = Judging {
            id: Some(id),
            is_late: true,
            skipped: None,
        };
        self.judge(data, judging, Utc::now()).await
    }

    async fn give_up(&self, data: &Value, error: &str) -> Result<(), JobError> {
        let found = self.monitor_of(data).await?;
        let monitor_id = found.map(|found| found.monitor_id);
        self.evaluator.give_up_message(monitor_id, error).await
    }
}

impl IncomingRequestJob {
    /// The monitor that a request was sent to.
    async fn monitor_of(&self, data: &Value) -> Result<Option<MonitorOfKey>, sqlx::Error> {
        let key = data.get("secretKey").and_then(Value::as_str);
        let column = MonitorKeyColumn::IncomingRequest;
        self.keys
            .find_monitor(column, key.unwrap_or_default(), INCOMING_REQUEST)
            .await
    }

    /// Where the request `id` to the monitor with this key waits when it cannot be judged for now.
    fn place_of(&self, secret_key: &str, id: String) -> Option<MessagePlace> {
        let queue = self.evaluator.records().queue()?;
        let job = jobs::INCOMING_REQUEST_INGEST;
        Some(MessagePlace::new(queue, job, secret_key, id))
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

        let project = id_in(data, "projectId");
        let res = self
            .work_through_pending_requests(secret_key_hash, project, now)
            .await;
        if let Err(ref err) = res {
            let comes_again = matches!(err, IngestError::NotItsTurn(_));
            if is_final_attempt && !comes_again && !matches!(err, IngestError::Dropped(_)) {
                self.queue_next_job_later(secret_key_hash, project).await;
            }
        }
        res
    }

    async fn work_through_pending_requests(
        &self,
        secret_key_hash: &str,
        project: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        self.pending_store.take_over_those_of(secret_key_hash).await;
        let mut evaluates_every_request: Option<bool> = None;
        let mut tried: usize = 0;
        let mut last_eval: Option<Evaluation> = None;

        while tried < self.max_requests_per_job {
            let oldest = self.pending_store.peek_oldest(secret_key_hash, project);
            let oldest = oldest.await?;
            let Some(oldest) = oldest else {
                return Ok(last_eval);
            };
            if let Some(place) = self.place_of(&oldest) {
                let is_behind = place.is_behind_others().await;
                if is_behind.map_err(|error| IngestError::Retry(error.to_string()))? {
                    let next =
                        incoming_request_pending_job(secret_key_hash, project, LOOKS_AGAIN_AFTER);
                    self.queue
                        .enqueue(&next)
                        .await
                        .map_err(IngestError::Retry)?;
                    return Ok(last_eval);
                }
            }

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
                // The newest may need the memory that this one has.
                drop(oldest);
                let newest = self.evaluate_newest_request(secret_key_hash, project, now);
                return newest.await;
            }

            if let Some(eval) = self
                .evaluate_request_in_turn(
                    secret_key_hash,
                    oldest,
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
            let next = incoming_request_pending_job(secret_key_hash, project, Duration::ZERO);
            self.queue
                .enqueue(&next)
                .await
                .map_err(IngestError::Retry)?;
        }

        Ok(last_eval)
    }

    async fn queue_next_job_later(&self, secret_key_hash: &str, project: Option<Uuid>) {
        let wait = RETRY_WAITING_REQUESTS_AFTER;
        let next = incoming_request_pending_job(secret_key_hash, project, wait);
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
        let sql = format!(
            r#"SELECT "projectId", {STEPS_UP_TO} FROM "Monitor" {LENGTH_OF_STEPS}
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        let read = read_with_steps(&self.pool, Room::for_steps(), &sql, monitor.monitor_id);
        let Some((row, _room)) = read.await? else {
            return Ok(false);
        };
        let steps: Option<Value> = row.try_get("monitorSteps").map_err(retry)?;
        Ok(steps.as_ref().is_some_and(steps_configure_grouping))
    }

    async fn evaluate_request_in_turn(
        &self,
        secret_key_hash: &str,
        mut request: PendingIncomingRequest,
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

        let judging = Judging {
            id: Some(&request.request_id),
            is_late: false,
            skipped: note.as_ref(),
        };
        let evaluated = match self.judge_waiting(&mut request.payload, judging, now).await {
            Ok(eval) => eval,
            Err(err) => {
                self.settle_failed_request(secret_key_hash, &request, err, false)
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
        project: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let newest = self.pending_store.peek_newest(secret_key_hash, project);
        let Some(mut newest) = newest.await? else {
            return Ok(None);
        };
        if newest.waiting > 1 {
            tracing::debug!(
                "Incoming request {} is its monitor's newest of {}: the older ones are superseded and not evaluated.",
                newest.request_id,
                newest.waiting
            );
        }
        let judging = Judging {
            id: Some(&newest.request_id),
            ..Judging::default()
        };
        let evaluated = match self.judge_waiting(&mut newest.payload, judging, now).await {
            Ok(eval) => eval,
            Err(err) => {
                self.settle_failed_request(secret_key_hash, &newest, err, true)
                    .await?;
                return Ok(None);
            }
        };

        self.remove_through(secret_key_hash, &newest).await?;
        Ok(evaluated)
    }

    /// Judges a request that waited. Its body is taken out of the `payload`.
    async fn judge_waiting(
        &self,
        payload: &mut Value,
        judging: Judging<'_>,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let job = IncomingRequestJobData::take(payload).map_err(dropped)?;
        self.single_job.judge_one(job, judging, now).await
    }

    async fn settle_failed_request(
        &self,
        secret_key_hash: &str,
        request: &PendingIncomingRequest,
        error: IngestError,
        remove_through_on_skip: bool,
    ) -> Result<(), IngestError> {
        // It was not judged at all: it stays the first in line, and its job comes again.
        if matches!(error, IngestError::NotItsTurn(_)) {
            return Err(error);
        }
        if matches!(error, IngestError::Dropped(_)) {
            let newest = self
                .pending_store
                .newest(secret_key_hash)
                .await
                .map_err(IngestError::Retry)?;
            let through_id = newest.as_deref().unwrap_or(request.request_id.as_str());
            let _ = self
                .pending_store
                .remove_through(secret_key_hash, through_id)
                .await;
            return Err(error);
        }

        if let (IngestError::Passing(reason), Some(place)) = (&error, self.place_of(request)) {
            tracing::warn!(
                "{reason} Incoming request {} waits, and is judged again before those that came after it.",
                request.request_id
            );
            let whole = self
                .pending_store
                .payload(secret_key_hash, &request.request_id)
                .await
                .map_err(IngestError::Retry)?;
            // None when it was skipped meanwhile, for newer ones.
            if let Some(whole) = whole {
                let project = self.single_job.project_of(&whole).await;
                place
                    .keep(&whole, project, 1)
                    .await
                    .map_err(|error| IngestError::Retry(error.to_string()))?;
            }
            return if remove_through_on_skip {
                self.remove_through(secret_key_hash, request).await
            } else {
                self.pending_store
                    .remove(secret_key_hash, &request.request_id)
                    .await
                    .map(|_| ())
                    .map_err(IngestError::Retry)
            };
        }

        let failures = self
            .pending_store
            .count_failure(secret_key_hash, &request.request_id)
            .await
            .map_err(IngestError::Retry)?;
        if failures >= MAX_ATTEMPTS_PER_REQUEST {
            self.single_job
                .give_up(&request.payload, &error.to_string())
                .await
                .map_err(|untold| IngestError::Retry(untold.to_string()))?;
            if remove_through_on_skip {
                self.remove_through(secret_key_hash, request).await?;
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

    /// Removes the monitor's newest request, with those before it, which it supersedes.
    async fn remove_through(
        &self,
        secret_key_hash: &str,
        newest: &PendingIncomingRequest,
    ) -> Result<(), IngestError> {
        self.pending_store
            .remove_through(secret_key_hash, &newest.request_id)
            .await
            .map_err(IngestError::Retry)?;
        self.pending_store
            .acknowledge_skipped(secret_key_hash, &newest.skipped)
            .await;
        Ok(())
    }

    /// Where a request waits that cannot be judged for now.
    fn place_of(&self, request: &PendingIncomingRequest) -> Option<MessagePlace> {
        let key = request.payload.get("secretKey").and_then(Value::as_str)?;
        self.single_job.place_of(key, request.request_id.clone())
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

/// Queues a job for the monitors whose requests wait with none to work through them (#17510): as
/// the server starts, and every minute.
pub async fn queue_jobs_of_left_waiting(
    store: &IncomingRequestPendingStore,
    pool: &PgPool,
    queue: &dyn MonitorIngestQueueSink,
) -> Result<(), String> {
    let monitors = store.left_waiting(pool).await?;
    if monitors.is_empty() {
        return Ok(());
    }
    let jobs: Vec<EnqueueJob> = monitors
        .iter()
        .map(|hash| incoming_request_pending_job(hash, None, Duration::ZERO))
        .collect();
    queue.enqueue_many(&jobs).await?;
    tracing::info!(
        monitors = monitors.len(),
        "Incoming requests waited with no job to evaluate them. They are evaluated now."
    );
    Ok(())
}

// ============================================================================
// 3. MonitorSweepEvaluationJob (`processMonitorSweepEvaluationFromQueue`)
// ============================================================================

/// The kind of the heartbeat sweep's checks, each of which is judged on the latest request that its
/// monitor got. The request may be large, so its job reads it and the check does not carry it, as
/// those of the kind `incoming-request` did, which a server of an earlier release still queues.
const LATEST_INCOMING_REQUEST: &str = "incoming-request-latest";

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
            "incoming-request" | LATEST_INCOMING_REQUEST => {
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
                let check = Value::Object(payload);
                let evaluated = if kind == LATEST_INCOMING_REQUEST {
                    self.evaluator.evaluate_latest_request(&check, now).await
                } else {
                    self.evaluator
                        .evaluate_incoming_request(&check, None, now)
                        .await
                };
                settle(evaluated)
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
                    "agentVersion": payload.and_then(|p| p.get("agentVersion")),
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

    async fn give_up(&self, data: &Value, error: &str) -> Result<(), JobError> {
        self.evaluator
            .give_up_check(id_in(data, "monitorId"), error)
            .await;
        Ok(())
    }
}

// ============================================================================
// 4. CheckHeartbeat (`IncomingRequestMonitor:CheckHeartbeat`)
// ============================================================================

/// The heartbeat sweep's job (`IncomingRequestMonitor:CheckHeartbeat`).
pub const CHECK_HEARTBEAT: &str = "IncomingRequestMonitor:CheckHeartbeat";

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
    /// When the latest request came that is kept with it.
    received_at: Option<DateTime<Utc>>,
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
    /// Where requests wait for their turn, so that none is left there without a job.
    pending_store: Option<IncomingRequestPendingStore>,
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
/// by id (`runMonitorSweep`'s page). Of their latest requests only the time: those may be large.
const SWEEP_PAGE_SQL: &str = r#"
    SELECT m."_id", m."projectId", m."monitorSteps", m."createdAt",
           m."incomingMonitorRequestAsReceived" ->> 'incomingRequestReceivedAt' AS "receivedAt",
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
        let lock_renewer = sweep_lock_renewer(&evaluator, &lock);
        Self {
            pool,
            evaluator,
            heartbeat_state,
            lock,
            lock_renewer,
            known_keys: None,
            received_at_store: None,
            pending_store: None,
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

    /// Has the sweep queue a job for the monitors whose requests wait in `store` without one
    /// ([`queue_jobs_of_left_waiting`]), on the queue of [`Self::with_sweep_queue`].
    pub fn with_pending_store(mut self, store: IncomingRequestPendingStore) -> Self {
        self.pending_store = Some(store);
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
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_inline_concurrency(mut self, concurrency: usize) -> Self {
        self.inline_concurrency = concurrency.max(1);
        self
    }

    /// Overrides the sweep lock lease renewer (for tests or Valkey-backed renewal).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_lock_renewer(mut self, renewer: Arc<dyn LockLeaseRenewer>) -> Self {
        self.lock_renewer = Some(renewer);
        self
    }

    /// One sweep, started at `now`: acquires the sweep lock, starts background lease
    /// renewal so large fleets finish cleanly past 60s, and stops early only if the lock
    /// is lost or `ctx.deadline` passes.
    pub async fn sweep(
        &self,
        ctx: &WorkerJobContext,
        now: DateTime<Utc>,
    ) -> Result<SweepOutcome, HandlerError> {
        let renewer = self.lock_renewer.clone();
        let Some(guard) = hold_sweep_lock(CHECK_HEARTBEAT, &self.lock, renewer).await? else {
            return Ok(SweepOutcome {
                skipped: true,
                judged: 0,
                dispatched_to_queue: 0,
            });
        };
        let started = Instant::now();
        let clock = SweepClock {
            started,
            now,
            deadline: &ctx.deadline,
            guard: &guard,
            has_renewer: self.lock_renewer.is_some(),
        };
        self.queue_jobs_of_left_waiting().await;
        let swept = self.sweep_pages(ctx, &clock).await;
        guard.release().await;
        swept.map(|(judged, dispatched_to_queue)| SweepOutcome {
            skipped: false,
            judged,
            dispatched_to_queue,
        })
    }

    /// Has the requests that wait without a job evaluated.
    async fn queue_jobs_of_left_waiting(&self) {
        let (Some(store), Some(queue)) = (&self.pending_store, &self.sweep_queue) else {
            return;
        };
        let queued = queue_jobs_of_left_waiting(store, &self.pool, queue.as_ref());
        if let Err(error) = queued.await {
            tracing::error!(
                %error,
                "Could not look for incoming requests that wait without a job. The next sweep looks again."
            );
        }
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
        let failed = |error: sqlx::Error| {
            HandlerError::failed_because(format!("{CHECK_HEARTBEAT}: {error}"), &error)
        };
        let page_sql = cut_where_steps_are_large(SWEEP_PAGE_SQL);
        let mut page_size = SWEEP_BATCH_SIZE;
        let mut cursor: Option<Uuid> = None;
        let mut judged = 0u64;
        let mut dispatched = 0u64;
        while clock.is_acquired() {
            let rows = sqlx::query(AssertSqlSafe(page_sql.as_str()))
                .bind(INCOMING_REQUEST)
                .bind(&statuses)
                .bind(cursor)
                .bind(page_size)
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
                        received_at: row
                            .try_get::<Option<String>, _>("receivedAt")?
                            .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
                            .map(|at| at.to_utc()),
                        created_at: row.try_get("createdAt")?,
                        stored_key: row.try_get("incomingRequestSecretKey")?,
                        current_status_id: row.try_get("currentMonitorStatusId")?,
                    })
                })
                .zip(&rows)
                .filter_map(|(read, row)| one_of_many("monitor", row.try_get("_id").ok(), read))
                .collect::<Vec<_>>();
            let Some(last) = rows.last() else {
                break;
            };
            cursor = Some(last.try_get("_id").map_err(failed)?);
            self.remember_keys(&page, clock).await;
            let (page_judged, page_dispatched) = self.check_page(ctx, &page, clock).await;
            judged += page_judged;
            dispatched += page_dispatched;
            match next_page_size(&rows, page_size, SWEEP_BATCH_SIZE).map_err(failed)? {
                Some(size) => page_size = size,
                None => break,
            }
        }
        Ok((judged, dispatched))
    }

    /// Of the monitors that seem silent, those that have no request waiting for its turn. One that
    /// waits was received, which nothing else may say once the cache has lost the arrivals.
    async fn without_waiting_requests(
        &self,
        silent: Vec<(&SweptMonitor, DueMonitor)>,
    ) -> Vec<DueMonitor> {
        let hashes: Vec<Option<String>> = silent
            .iter()
            .map(|(monitor, _)| self.reveal_key(monitor))
            .map(|key| key.map(|key| IncomingRequestPendingStore::get_secret_key_hash(&key)))
            .collect();
        let waiting = match &self.pending_store {
            Some(store) => {
                let asked: Vec<String> = hashes.iter().flatten().cloned().collect();
                store.that_wait(&asked).await
            }
            None => Ok(HashSet::new()),
        };
        let waiting = match waiting {
            Ok(waiting) => waiting,
            Err(error) => {
                tracing::error!(
                    %error,
                    "Could not look for incoming requests that wait, so no monitor is taken for silent. The next sweep looks again."
                );
                return Vec::new();
            }
        };
        let has_waiting =
            |hash: &Option<String>| hash.as_ref().is_some_and(|hash| waiting.contains(hash));
        silent
            .into_iter()
            .zip(hashes)
            .filter(|(_, hash)| !has_waiting(hash))
            .map(|((_, due), _)| due)
            .collect()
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

    /// `checkHeartbeatPage`: exact Node order —
    /// 1. batched check-stamp write fencing (`getWritesDueBatch` -> bounded concurrent PG writes -> `markWrittenBatch`),
    /// 2. filter to monitors whose criteria check `Incoming Request`,
    /// 3. pipelined `IncomingRequestReceivedAtStore::track_batch` + `get_keeping_since`,
    /// 4. pipelined `MonitorHeartbeatState::can_skip_evaluation_batch`,
    /// 5. arrival-store restart grace, `ReceivingCoverage` outage grace & requests that wait,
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
                let stored = monitor
                    .received_at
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
        let mut silent: Vec<(&SweptMonitor, DueMonitor)> = Vec::new();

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
                    "Incoming request monitor {}: a request of it from before the arrival store kept arrivals may not be known. Skipping.",
                    monitor.monitor_id
                );
                continue;
            }
            if let Some(coverage) = self.evaluator.receiving_coverage() {
                let window_minutes = shortest_heartbeat_window_minutes(&monitor.steps);
                let cutoff = match silence_cutoffs.get(&window_minutes).copied() {
                    Some(c) => c,
                    None => {
                        let read = coverage.get_silence_cutoff(window_minutes, checked_at);
                        // Nobody is silent while it is not known since when: the next sweep
                        // looks again (#17766).
                        let Ok(c) = read.await else {
                            return (0, 0);
                        };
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
            let due = DueMonitor {
                monitor_id: monitor.monitor_id,
                project_id: monitor.project_id,
                check: request,
            };
            silent.push((monitor, due));
        }
        let due = self.without_waiting_requests(silent).await;

        if due.is_empty() || !clock.is_acquired() {
            return (0, 0);
        }

        // 6. Horizontal bulk fan-out to MonitorIngest (unless MONITOR_SWEEP_INLINE_ONLY=true).
        let judges = SweepJudges {
            job_name: CHECK_HEARTBEAT,
            kind: LATEST_INCOMING_REQUEST,
            queue: self.sweep_queue.as_deref().filter(|_| !self.inline_only),
            concurrency: self.inline_concurrency,
        };
        let evaluator = &self.evaluator;
        let judge = |request: Value| {
            let evaluator = evaluator.clone();
            async move {
                evaluator
                    .evaluate_latest_request(&request, checked_at)
                    .await
            }
        };
        let page = judges.judge(ctx, clock, None, due, judge).await;
        (page.judged, page.dispatched)
    }
}

/// Whether a monitor that seems silent may have sent a request the arrival store does not know,
/// from before it kept them (`CheckHeartbeat.isWithinArrivalStoreGrace`).
pub fn is_within_arrival_store_grace(
    monitor_steps: &Value,
    received_at: DateTime<Utc>,
    checked_at: DateTime<Utc>,
    keeping_since: Option<DateTime<Utc>>,
) -> bool {
    if keeping_since.is_none_or(|since| received_at >= since) {
        return false;
    }
    let window_ms = shortest_heartbeat_window_minutes(monitor_steps).saturating_mul(60_000);
    // Only the arrivals since the last one that was written to the monitor are not known.
    let written_every_secs =
        MonitorHeartbeatState::get_incoming_request_write_every_seconds(monitor_steps);
    let unwritten_ms = i64::try_from(written_every_secs).unwrap_or(0) * 1000;
    let silent_ms = checked_at.timestamp_millis() - received_at.timestamp_millis();
    (window_ms..window_ms.saturating_add(unwritten_ms)).contains(&silent_ms)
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

/// The sweep's check of a monitor: when its latest request arrived (merging
/// any newer arrival from `IncomingRequestReceivedAtStore` /
/// `MonitorHeartbeatState`, or when the monitor was made when none did) as of
/// `checked_at`, checked only for when it was received. What the request says
/// is read when it is judged.
fn heartbeat_request(
    monitor: &SweptMonitor,
    live_arrival: Option<DateTime<Utc>>,
    checked_at: DateTime<Utc>,
) -> (Value, DateTime<Utc>) {
    let mut request = Map::new();
    let latest_received = match (monitor.received_at, live_arrival) {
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
