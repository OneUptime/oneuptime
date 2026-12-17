//! The worker's side of an Incoming Request monitor (#14140): the requests
//! the endpoint queues on MonitorIngest ([`IncomingRequestJob`], Node's
//! `processIncomingRequestFromQueue`), and the heartbeat sweep that judges
//! every such monitor on when it last received one ([`CheckHeartbeat`],
//! Node's `IncomingRequestMonitor:CheckHeartbeat`).

use crate::criteria::{check_on, filter_type};
use crate::edge::KnownKeys;
use crate::evaluator::{refusals, Evaluation, EvaluationError, PgMonitorEvaluator};
use crate::heartbeat_state::HeartbeatArrivalKind;
use crate::incoming_request::{
    iso_time, object_id_json, redact_monitor_secret, to_millisecond, IncomingMonitorRequest,
    IncomingRequestJobData, INCOMING_REQUEST,
};
use crate::incoming_secrets::SecretGate;
use crate::infra_scoping::MAX_MONITOR_WINDOW_MINUTES;
use crate::ingest_jobs::{jobs, IngestError, IngestJob};
use crate::json::truthy;
use crate::monitor_keys::{KeySecrets, MonitorKeyColumn, MonitorKeys, PresentedKey};
use crate::probe_store::ACTIVE_SUBSCRIPTION_STATUSES;
use crate::records::criteria_of_steps;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, DistributedLock};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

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

/// A request for an Incoming Request monitor, queued by the endpoint on its
/// own (Node's `processIncomingRequestFromQueue`, with the queue's requests
/// not coalesced): its monitor found by its key, held to its project's
/// secret requirement, the monitor's key swept out of it, and judged
/// against its monitor.
///
/// Node also coalesces a monitor's waiting requests in Valkey
/// (`IncomingRequestLatestPayloadStore`, `IncomingRequestPendingStore`) and
/// keeps when each monitor last received one there
/// (`IncomingRequestReceivedAtStore`); neither is ported, so each request
/// is a job of its own here, as Node queues them with coalescing off.
#[derive(Debug, Clone)]
pub struct IncomingRequestJob {
    evaluator: PgMonitorEvaluator,
    keys: MonitorKeys,
    gate: SecretGate,
    known_keys: Option<KnownKeys>,
}

impl IncomingRequestJob {
    pub fn new(evaluator: PgMonitorEvaluator, keys: MonitorKeys, gate: SecretGate) -> Self {
        Self {
            evaluator,
            keys,
            gate,
            known_keys: None,
        }
    }

    /// The same, telling the endpoint which keys are real monitors' in
    /// `known_keys`, as Node's worker does: each key it finds a monitor for
    /// is remembered, each it finds none for forgotten.
    pub fn with_known_keys(self, known_keys: KnownKeys) -> Self {
        Self {
            known_keys: Some(known_keys),
            ..self
        }
    }

    /// Applies the request queued as `data`, at `now`. A request for a
    /// monitor that is not being checked, or that its project's secret
    /// requirement refuses, is handled without being judged (`None`).
    pub async fn apply_at(
        &self,
        data: &Value,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let job = IncomingRequestJobData::read(data)
            .map_err(|message| IngestError::Dropped(message.to_string()))?;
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
        // Remembered for the endpoint even when the request is refused
        // below or its monitor is paused: a later request with a wrong
        // secret is refused there, and counted.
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
        let headers =
            redact_monitor_secret(&Value::Object(decision.request_headers), &job.secret_key);
        let request = IncomingMonitorRequest {
            project_id: monitor.project_id,
            monitor_id: monitor.monitor_id,
            request_headers: headers.as_object().cloned().unwrap_or_default(),
            request_body: job
                .request_body
                .as_ref()
                .map(|body| redact_monitor_secret(body, &job.secret_key)),
            request_method: job.http_method(),
            received_at: job.received_at(now),
            checked_at: to_millisecond(now),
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
                .record_not_evaluated(
                    monitor.project_id,
                    monitor.monitor_id,
                    INCOMING_REQUEST,
                    monitor.keep_response_content,
                    &request.to_json(),
                    reason,
                    now,
                )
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
            .evaluate_incoming_request(&request.to_json(), Some(presented), now)
            .await;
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
}

/// The heartbeat sweep's job (`IncomingRequestMonitor:CheckHeartbeat`).
pub const CHECK_HEARTBEAT: &str = "IncomingRequestMonitor:CheckHeartbeat";

/// How many monitors the sweep reads at a time (`MONITOR_SWEEP_BATCH_SIZE`).
pub const SWEEP_BATCH_SIZE: i64 = 100;

/// How long a sweep holds its lock (`lockTimeout`). Node's lock is renewed
/// while the sweep runs; this one is not, so a sweep stops once it has run
/// this long, and the next tick goes on from the first monitor.
pub const SWEEP_LOCK_TTL: Duration = Duration::from_secs(60);

/// How often a monitor's last heartbeat check is written down
/// (`HEARTBEAT_CHECK_STAMP_WRITE_EVERY_SECONDS`).
pub const CHECK_STAMP_WRITE_EVERY: Duration = Duration::from_secs(300);

/// The sweep's lock (`Semaphore.lock` of `monitor-heartbeat-sweep`).
pub fn sweep_lock_key(job_name: &str) -> String {
    format!("mutex:monitor-heartbeat-sweep-{job_name}")
}

/// The fence that keeps a monitor's last heartbeat check from being written
/// down more often than [`CHECK_STAMP_WRITE_EVERY`] (`MonitorHeartbeatState`'s
/// write fence for `incoming-request-check`, in `GlobalCache`).
pub fn check_stamp_fence_key(monitor_id: Uuid) -> String {
    format!("monitor-heartbeat-write-incoming-request-check-{monitor_id}")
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
    /// Its URL key, as stored.
    stored_key: Option<String>,
}

/// The heartbeat sweep (`IncomingRequestMonitor:CheckHeartbeat`): every
/// enabled Incoming Request monitor of an active project whose criteria ask
/// when a request was last received is judged on its latest request, as of
/// now. A monitor that never received one is judged from when it was made.
///
/// Node's sweep skips a monitor whose latest request was judged and whose
/// shortest heartbeat window has not passed since, and one that OneUptime
/// was not receiving requests for; both need what Node keeps in Valkey and
/// ClickHouse (`MonitorHeartbeatState`'s evaluations,
/// `IncomingRequestReceivedAtStore`, `ReceivingCoverage`), not ported here:
/// each monitor is judged on each tick, as Node judges them when it cannot
/// read those.
#[derive(Clone)]
pub struct CheckHeartbeat {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
    /// Where the check-stamp fences are kept.
    cache: Arc<dyn CacheBackend>,
    /// Where the sweep's lock is taken.
    lock: Arc<dyn DistributedLock>,
    /// Where each swept monitor's key is told to the endpoint, and the
    /// secrets the keys are kept encrypted under.
    known_keys: Option<(KnownKeys, KeySecrets)>,
}

impl fmt::Debug for CheckHeartbeat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CheckHeartbeat").finish_non_exhaustive()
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
    SELECT m."_id", m."projectId", m."monitorSteps", m."incomingMonitorRequestAsReceived", m."createdAt",
           m."incomingRequestSecretKey"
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
    /// The monitors judged.
    pub judged: u64,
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
        Self {
            pool,
            evaluator,
            cache,
            lock,
            known_keys: None,
        }
    }

    /// The same, telling the endpoint every swept monitor's key in
    /// `known_keys`, as Node's sweep does each page
    /// (`IncomingRequestKnownKeyStore.rememberBatch`): the keys are read
    /// with `secrets`.
    pub fn with_known_keys(self, known_keys: KnownKeys, secrets: KeySecrets) -> Self {
        Self {
            known_keys: Some((known_keys, secrets)),
            ..self
        }
    }

    /// One sweep, started at `now`: each page is judged as of `now` and the
    /// time the sweep has taken since. What failed goes to `ctx`'s report;
    /// the sweep stops when its lock would have run out or `ctx`'s deadline
    /// passes, and the next one starts again from the first monitor.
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
                });
            }
            Err(error) => {
                // This run checked no monitor, and ends as failed rather
                // than as a run that went fine (`RunLockUnavailableError`).
                return Err(HandlerError::Failed(format!(
                    "{CHECK_HEARTBEAT} could not take the sweep lock: {error}"
                )));
            }
        };
        let started = Instant::now();
        let clock = SweepClock {
            started,
            now,
            deadline: &ctx.deadline,
        };
        let swept = self.sweep_pages(ctx, &clock).await;
        if let Err(error) = self.lock.release(&lease).await {
            tracing::error!(%error, "{CHECK_HEARTBEAT}: failed to release sweep lock");
        }
        swept.map(|judged| SweepOutcome {
            skipped: false,
            judged,
        })
    }

    async fn sweep_pages(
        &self,
        ctx: &WorkerJobContext,
        clock: &SweepClock<'_>,
    ) -> Result<u64, HandlerError> {
        let statuses: Vec<String> = ACTIVE_SUBSCRIPTION_STATUSES
            .iter()
            .map(ToString::to_string)
            .collect();
        let failed =
            |error: sqlx::Error| HandlerError::Failed(format!("{CHECK_HEARTBEAT}: {error}"));
        let mut cursor: Option<Uuid> = None;
        let mut judged = 0;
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
                        steps: row
                            .try_get::<Option<Value>, _>("monitorSteps")?
                            .unwrap_or(Value::Null),
                        as_received: row.try_get("incomingMonitorRequestAsReceived")?,
                        created_at: row.try_get("createdAt")?,
                        stored_key: row.try_get("incomingRequestSecretKey")?,
                    })
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()
                .map_err(failed)?;
            let Some(last) = page.last() else {
                break;
            };
            cursor = Some(last.monitor_id);
            self.remember_keys(&page, clock).await;
            judged += self.check_page(ctx, &page, clock).await;
            if rows.len() < SWEEP_BATCH_SIZE as usize {
                break;
            }
        }
        Ok(judged)
    }

    /// Every monitor's key on the page, as one the endpoint knows, while
    /// the sweep still holds its lock: those of monitors it does not judge
    /// too.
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

    /// `checkHeartbeatPage`: each monitor with steps has its heartbeat check
    /// written down when it is due, and each whose criteria ask when a
    /// request was last received is judged on its latest request, as of
    /// now. A monitor whose check could not be written down is not judged.
    async fn check_page(
        &self,
        ctx: &WorkerJobContext,
        page: &[SweptMonitor],
        clock: &SweepClock<'_>,
    ) -> u64 {
        let with_steps = page
            .iter()
            .filter(|monitor| truthy(Some(&monitor.steps)))
            .take_while(|_| clock.is_acquired());
        let mut stamped: Vec<&SweptMonitor> = Vec::new();
        let mut writes = BatchCount::default();
        for monitor in with_steps {
            match self.stamp_check(monitor.monitor_id, clock.now()).await {
                Ok(written) => {
                    writes.done += u64::from(written);
                    stamped.push(monitor);
                }
                Err(error) => {
                    tracing::error!(
                        %error,
                        "Error while processing incoming request monitor: {}",
                        monitor.monitor_id
                    );
                    writes.fail(error.to_string());
                }
            }
        }
        writes.report(ctx, "status check time writes");
        let eligible: Vec<&SweptMonitor> = stamped
            .into_iter()
            .filter(|monitor| checks_arrivals(&monitor.steps))
            .collect();
        let live_arrivals = match self.evaluator.heartbeat_state() {
            Some(hb) if !eligible.is_empty() => {
                let ids: Vec<Uuid> = eligible.iter().map(|m| m.monitor_id).collect();
                hb.get_latest_arrivals(HeartbeatArrivalKind::IncomingRequest, &ids)
                    .await
            }
            _ => HashMap::new(),
        };
        let checked_at = to_millisecond(clock.now());
        let mut silence_cutoffs: HashMap<i64, DateTime<Utc>> = HashMap::new();
        let mut judgements = BatchCount::default();
        for monitor in eligible.into_iter().take_while(|_| clock.is_acquired()) {
            let live_arrival = live_arrivals.get(&monitor.monitor_id).copied();
            let (request, effective_received_at) =
                heartbeat_request(monitor, live_arrival, checked_at);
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
            let judged = self
                .evaluator
                .evaluate_incoming_request(&request, None, checked_at)
                .await;
            match judged.map_err(IngestError::from) {
                Ok(_) => judgements.done += 1,
                Err(IngestError::Retry(error)) => {
                    tracing::error!(
                        "Error while processing incoming request monitor: {}: {error}",
                        monitor.monitor_id
                    );
                    judgements.fail(error);
                }
                // Paused or gone since its page was read, or judged with
                // what is not ported: nobody can act on it
                // (`isNonActionableIngestError`).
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
        judged
    }

    /// Writes down when the monitor was last checked for a heartbeat, unless
    /// it was in the last five minutes (`incomingRequestMonitorHeartbeatCheckedAt`,
    /// fenced by `MonitorHeartbeatState`); whether it was written. When the
    /// fence cannot be read it is written, as Node writes it when Valkey
    /// cannot be reached.
    async fn stamp_check(&self, monitor_id: Uuid, now: DateTime<Utc>) -> Result<bool, sqlx::Error> {
        let fence = check_stamp_fence_key(monitor_id);
        if let Ok(Some(_)) = self.cache.get(&fence).await {
            return Ok(false);
        }
        sqlx::query(
            r#"UPDATE "Monitor" SET "incomingRequestMonitorHeartbeatCheckedAt" = $2, "updatedAt" = CURRENT_TIMESTAMP WHERE "_id" = $1"#,
        )
        .bind(monitor_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        if let Err(error) = self
            .cache
            .set(&fence, "-".to_string(), CHECK_STAMP_WRITE_EVERY)
            .await
        {
            tracing::debug!(%error, "Could not fence a heartbeat write.");
        }
        Ok(true)
    }
}

/// When a sweep started, and how long it may go on.
struct SweepClock<'a> {
    started: Instant,
    now: DateTime<Utc>,
    deadline: &'a JobDeadline,
}

impl SweepClock<'_> {
    /// Whether the sweep still holds its lock (`mutex.isAcquired`), and its
    /// run's deadline has not passed.
    fn is_acquired(&self) -> bool {
        self.started.elapsed() < SWEEP_LOCK_TTL && !self.deadline.has_passed()
    }

    /// The time now, as the sweep's start and how long it has taken since.
    fn now(&self) -> DateTime<Utc> {
        let elapsed = chrono::Duration::from_std(self.started.elapsed()).unwrap_or_default();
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

/// The request a monitor is judged on by the sweep: its latest, as it
/// arrived, with when it arrived (merging any newer cached arrival from
/// `MonitorHeartbeatState`, or when the monitor was made when none did)
/// as of `checked_at`, checked only for when it was received.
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
    let stored_received_at = request
        .get("incomingRequestReceivedAt")
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.with_timezone(&Utc));
    let latest_received = match (stored_received_at, live_arrival) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => monitor.created_at,
    };
    // `getReceivedAtAsOf`: never later than the check.
    let received_at = to_millisecond(latest_received.min(checked_at));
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
        } else {
            format!("{CHECK_HEARTBEAT}: {} monitors judged", outcome.judged)
        };
        Ok(JobExecutionResult {
            records_processed: outcome.judged,
            summary,
        })
    }
}
