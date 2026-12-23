//! The worker driver: what keeps a booted [`WorkerRuntime`] working, as
//! Node's queue workers and BullMQ's repeatable jobs keep Node's.
//!
//! [`WorkerRuntime::run`] works the queues the catalog's jobs run on
//! (`Worker`, `WorkerCritical`, `WorkerNotifications`), and those named with
//! [`WorkerRuntime::also_work`] for jobs registered outside the catalog, that
//! this process takes (`WORKER_QUEUES`), until told to stop. A queue no job
//! here runs on is left alone, as Node starts a queue's worker only where a
//! processor for it is registered: its jobs wait for a server that runs them.
//!
//! - **Scheduled runs.** Each schedule this process runs has its next run
//!   queued ahead of time, delayed until it falls due, as BullMQ keeps a
//!   repeatable job's next run waiting; when it falls due the one after is
//!   queued. A run is keyed by its job and due time, so however many
//!   replicas queue it there is one; one whose time has passed by the
//!   database's clock is not queued again. A run that falls due while no
//!   worker runs is run once, late, as BullMQ runs it.
//! - **Queues.** Each queue is worked with its concurrency, and each job it
//!   runs holds a lease as long as the queue's lock (BullMQ's
//!   `lockDuration`), renewed every half of it. The queue's worker waits for
//!   jobs as long as its `drainDelay` between looks, and is woken at once by
//!   `ou_jobs_available` and at the time the next queued job falls due.
//! - **Stalled jobs.** A running job whose lease lapsed (its worker died) goes
//!   back to its queue, as BullMQ's stalled-job check sends it back, every
//!   minute (every two where the queue's lock lasts two or more); a job that
//!   stalls more often than the queue allows fails.
//! - **Retention.** At each check, finished jobs past what the queue keeps
//!   (`removeOnComplete`, `removeOnFail`) are removed.
//! - **Schedule claims.** The claims [`WorkerRuntime::init_catalog`] made are
//!   renewed every minute, as Node renews its own.
//! - **Queue sizes.** How many jobs each queue holds, by state, is read for the
//!   Monitor OneUptime page's `queue.size` as the driver starts and every 30
//!   seconds ([`WorkerRuntime::read_queue_sizes`]).
//!
//! On shutdown it stops taking jobs and waits for the running ones until the
//! drain runs out; a job still running then is left to the stalled-job check,
//! as a Node worker's is when its process ends.

use crate::cron::CronExpression;
use crate::execution::{DeadlineReason, JobDeadline, SCHEDULE_CLAIM_TTL_MS};
use crate::queue_backends::due_run_key;
use crate::queues::{QueueName, SCHEDULE_CLAIMED_QUEUES};
use crate::{JobProcessOutcome, WorkerConfig, WorkerError, WorkerRuntime};
use chrono::{DateTime, Utc};
use ou_jobs::ClaimedJob;
use ou_runtime::app_metrics::database::{
    observe_queue_job_connections, QueueJobConnectionsSnapshot,
};
use ou_runtime::faults::{caught, essential};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::Instant;

/// What a job that stalled more often than its queue allows fails with,
/// in BullMQ's words.
pub const STALLED_TOO_OFTEN: &str = "job stalled more than allowable limit";

/// How long an idle BullMQ worker waits for a job, by default (`drainDelay`).
const DEFAULT_DRAIN_DELAY: Duration = Duration::from_secs(5);

/// The least time a queue's worker waits before looking again.
const SHORTEST_LOOK_AGAIN: Duration = Duration::from_millis(50);

/// How long the scheduler waits before trying again a run it could not queue.
const QUEUE_RUN_AGAIN_AFTER: Duration = Duration::from_secs(5);

/// What Node's shutdown keeps for the tiers after its Workers tier and for
/// its last line (`SHUTDOWN_TIER_RESERVE_MS` and `SHUTDOWN_FINAL_MARGIN_MS`).
const KEPT_FOR_LATER_TIERS: Duration = Duration::from_millis(8_500);

/// The least time a shutdown handler is given (`MIN_SHUTDOWN_HANDLER_BUDGET_MS`).
const SHORTEST_DRAIN: Duration = Duration::from_secs(1);

/// Node's overall shutdown deadline, by default (`GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS`).
const NODE_SHUTDOWN_DEADLINE: Duration = Duration::from_secs(45);

/// How often Node renews its schedule claims (`SCHEDULE_CLAIM_REFRESH_MS`).
const CLAIM_REFRESH_EVERY: Duration = Duration::from_secs(60);

/// How often each queue worker renews its per-queue liveness heartbeat.
const WORKER_HEARTBEAT_EVERY: Duration = Duration::from_secs(30);

/// How long a per-queue worker heartbeat stays live if the process dies ungracefully.
const WORKER_HEARTBEAT_TTL: Duration = Duration::from_secs(90);

/// How often the queues' sizes are read for `queue.size`.
const QUEUE_SIZES_READ_EVERY: Duration = Duration::from_secs(30);

/// How [`WorkerRuntime::run`] works.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverSettings {
    /// How long shutdown waits for the jobs running when it starts.
    pub drain: Duration,
    /// How often this process renews its schedule claims.
    pub claim_refresh_every: Duration,
    /// How often each queue's stalled jobs are taken back and its finished
    /// jobs trimmed; `None` for BullMQ's `stalledInterval` as Node sets it.
    pub stalled_check_every: Option<Duration>,
    /// Every queue's job lease, in place of the queue's lock; `None` keeps
    /// each queue's.
    pub lock_duration: Option<Duration>,
    /// Optional process-wide cap on concurrent jobs across all queues, keeping
    /// total DB connection demand bounded under load (`#14409`).
    pub max_concurrent_jobs: Option<usize>,
}

impl DriverSettings {
    /// A driver for a process that shuts down within `deadline`: as Node's
    /// Workers tier, it drains in what is left of it but the later tiers'
    /// reserve, and at least a second.
    pub fn for_shutdown_within(deadline: Duration) -> Self {
        Self {
            drain: deadline
                .saturating_sub(KEPT_FOR_LATER_TIERS)
                .max(SHORTEST_DRAIN),
            claim_refresh_every: CLAIM_REFRESH_EVERY,
            stalled_check_every: None,
            lock_duration: None,
            max_concurrent_jobs: None,
        }
    }

    /// Caps total in-flight jobs across all worked queues on this process (`#14409`).
    pub fn with_max_concurrent_jobs(mut self, max: usize) -> Self {
        self.max_concurrent_jobs = Some(max.max(1));
        self
    }
}

impl Default for DriverSettings {
    /// A driver for Node's default shutdown deadline (45 seconds).
    fn default() -> Self {
        Self::for_shutdown_within(NODE_SHUTDOWN_DEADLINE)
    }
}

/// A running job the stalled-job check took back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StalledJob {
    /// The job's id.
    pub id: i64,
    /// The job's name.
    pub job_name: String,
    /// Whether it failed, having stalled more often than its queue allows;
    /// else it went back to the queue.
    pub failed: bool,
}

/// What [`WorkerRuntime::run`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkerRunReport {
    /// The queues worked.
    pub queues: Vec<QueueName>,
    /// The jobs taken from them.
    pub jobs_taken: u64,
    /// The scheduled runs this process queued (not those another had).
    pub runs_queued: u64,
    /// The jobs still running when the drain ran out, as Node names them:
    /// `Worker/Job:Name (job 7, 61 s in)`.
    pub unfinished: Vec<String>,
}

#[derive(Debug, Default)]
struct Counts {
    jobs_taken: AtomicU64,
    runs_queued: AtomicU64,
}

struct QueueLoopContext {
    queue: QueueName,
    lease: Duration,
    wake: Arc<Notify>,
    stop: Stop,
    counts: Arc<Counts>,
    global_slots: Option<Arc<QueueJobSlots>>,
    claimed_tx: mpsc::UnboundedSender<(String, Option<DateTime<Utc>>)>,
}

/// A schedule this process runs, and the run of it it queued last.
#[derive(Debug)]
struct Schedule {
    job_name: String,
    queue: QueueName,
    expr: CronExpression,
    due: Option<DateTime<Utc>>,
    /// `true` once `due` has fallen due and we are waiting for a worker to
    /// claim the already-queued run before enqueuing another (`#14409`).
    awaiting_claim: bool,
}

/// A job a queue's worker runs.
#[derive(Debug)]
struct RunningJob {
    job_name: String,
    started: Instant,
}

/// The jobs a queue's worker runs, by job id and the order it took them.
type RunningJobs = Arc<Mutex<BTreeMap<(i64, u64), RunningJob>>>;

/// A job's place among those its queue's worker runs, given up when its
/// task ends, however it ends.
#[derive(Debug)]
struct Running {
    jobs: RunningJobs,
    key: (i64, u64),
}

impl Running {
    fn start(jobs: &RunningJobs, key: (i64, u64), queue: QueueName, claimed: &ClaimedJob) -> Self {
        let job = RunningJob {
            job_name: job_name_of_on(queue, &claimed.payload),
            started: Instant::now(),
        };
        jobs.lock().insert(key, job);
        Self {
            jobs: Arc::clone(jobs),
            key,
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.jobs.lock().remove(&self.key);
    }
}

/// When the driver stops: by when the running jobs are to end, and how long
/// that gives them.
#[derive(Debug, Clone, Copy)]
struct Drain {
    deadline: Instant,
    budget: Duration,
}

/// Set to the drain when the driver stops.
type Stop = watch::Receiver<Option<Drain>>;

/// Each worked queue's wakeup.
type Wakes = Arc<BTreeMap<QueueName, Arc<Notify>>>;

/// Each worked auxiliary raw queue's wakeup.
type RawWakes = Arc<BTreeMap<&'static str, Arc<Notify>>>;

impl WorkerRuntime {
    /// Works this process's queues and queues its schedules' runs as they fall
    /// due, until `shutdown` settles; then stops taking jobs and drains the
    /// running ones within `settings.drain`. Refuses before the boot gate
    /// opens. With `DISABLE_QUEUE_WORKERS` it takes no job and queues no run.
    pub async fn run<S>(
        self: Arc<Self>,
        settings: DriverSettings,
        shutdown: S,
    ) -> Result<WorkerRunReport, WorkerError>
    where
        S: Future<Output = ()> + Send,
    {
        self.run_until(settings, Box::pin(shutdown)).await
    }

    async fn run_until(
        self: Arc<Self>,
        settings: DriverSettings,
        shutdown: Pin<Box<dyn Future<Output = ()> + Send + '_>>,
    ) -> Result<WorkerRunReport, WorkerError> {
        if !self.boot.is_gate_open() {
            return Err(WorkerError::BootGateClosed);
        }
        if self.config.disable_queue_workers {
            tracing::info!(
                "DISABLE_QUEUE_WORKERS=true — Worker queue consumers not registered (api role)."
            );
        }
        let queues = self.driven_queues();
        let heartbeat_every = settings
            .claim_refresh_every
            .min(WORKER_HEARTBEAT_EVERY)
            .max(Duration::from_millis(50));
        let heartbeat_ttl = heartbeat_every.saturating_mul(3).max(WORKER_HEARTBEAT_TTL);
        if !queues.is_empty() {
            tracing::info!("{}", workers_started_words(&queues, &self.config));
            if let Err(err) = self
                .process_registry
                .heartbeat_queue_workers(
                    &queues,
                    &self.config.worker_id,
                    &self.config.app_version,
                    heartbeat_ttl,
                )
                .await
            {
                tracing::warn!(
                    "Could not record initial queue worker heartbeats for {}: {err}",
                    self.config.worker_id
                );
            }
        }

        let (stop_all, stop) = watch::channel(None);
        let wakes: Wakes = Arc::new(
            queues
                .iter()
                .map(|queue| (*queue, Arc::new(Notify::new())))
                .collect(),
        );
        let active_named_queues: Vec<crate::NamedQueueBinding> = self
            .named_queues
            .lock()
            .iter()
            .copied()
            .filter(|b| {
                !self.config.disable_queue_workers
                    && self.config.worker_queues.is_worked_here(b.parent_queue)
            })
            .collect();
        let raw_wakes: RawWakes = Arc::new(
            active_named_queues
                .iter()
                .map(|b| (b.raw_queue, Arc::new(Notify::new())))
                .collect(),
        );
        let counts = Arc::new(Counts::default());
        let global_slots = settings
            .max_concurrent_jobs
            .map(|cap| Arc::new(QueueJobSlots::new(cap.max(1))));
        let _slots_active = global_slots.as_ref().map(|slots| {
            let active = Arc::new(AtomicBool::new(true));
            let reader_slots = Arc::clone(slots);
            let reader_active = Arc::clone(&active);
            observe_queue_job_connections(move || {
                reader_active
                    .load(Ordering::Acquire)
                    .then(|| reader_slots.snapshot())
            });
            ActiveGuard(active)
        });
        let (claimed_tx, claimed_rx) = mpsc::unbounded_channel::<(String, Option<DateTime<Utc>>)>();
        let mut tasks = JoinSet::new();
        match self.queue_backend.job_wakeups().await {
            Ok(heard) => {
                tasks.spawn(wake_queues(
                    heard,
                    Arc::clone(&wakes),
                    Arc::clone(&raw_wakes),
                    stop.clone(),
                ));
            }
            Err(err) => tracing::warn!("Queue workers could not hear about queued jobs, and look for them every few seconds instead: {err}"),
        }
        for queue in &queues {
            let lease = settings
                .lock_duration
                .unwrap_or(queue.policy().lock_duration);
            let wake = Arc::clone(&wakes[queue]);
            tasks.spawn(essential(
                "A queue's worker",
                Arc::clone(&self).work_queue(QueueLoopContext {
                    queue: *queue,
                    lease,
                    wake,
                    stop: stop.clone(),
                    counts: Arc::clone(&counts),
                    global_slots: global_slots.clone(),
                    claimed_tx: claimed_tx.clone(),
                }),
            ));
            let every = settings
                .stalled_check_every
                .unwrap_or(stalled_interval(lease));
            tasks.spawn(Arc::clone(&self).look_after_queue(*queue, every, stop.clone()));
        }
        for binding in active_named_queues {
            let lease = settings
                .lock_duration
                .unwrap_or(binding.parent_queue.policy().lock_duration);
            let wake = Arc::clone(&raw_wakes[&binding.raw_queue]);
            tasks.spawn(essential(
                "A queue's worker",
                Arc::clone(&self).work_raw_queue(
                    binding,
                    lease,
                    wake,
                    stop.clone(),
                    Arc::clone(&counts),
                    global_slots.clone(),
                ),
            ));
            let every = settings
                .stalled_check_every
                .unwrap_or(stalled_interval(lease));
            tasks.spawn(Arc::clone(&self).look_after_raw_queue(binding, every, stop.clone()));
        }
        if !queues.is_empty() {
            tasks.spawn(Arc::clone(&self).keep_queue_worker_heartbeats(
                queues.clone(),
                heartbeat_every,
                heartbeat_ttl,
                stop.clone(),
            ));
        }
        tasks.spawn(essential(
            "The scheduler of due jobs",
            Arc::clone(&self).queue_due_runs(
                Arc::clone(&wakes),
                stop.clone(),
                Arc::clone(&counts),
                claimed_rx,
            ),
        ));
        drop(claimed_tx);
        tasks.spawn(Arc::clone(&self).keep_queue_sizes(stop.clone()));
        tasks.spawn(Arc::clone(&self).keep_schedule_claims(settings.claim_refresh_every, stop));

        shutdown.await;
        self.shutdown_begun.send_replace(true);
        let _ = stop_all.send(Some(Drain {
            deadline: Instant::now() + settings.drain,
            budget: settings.drain,
        }));
        let mut unfinished = Vec::new();
        while let Some(ended) = tasks.join_next().await {
            unfinished.extend(ended.unwrap_or_default());
        }
        if !queues.is_empty() {
            if let Err(err) = self
                .process_registry
                .remove_queue_worker(&queues, &self.config.worker_id)
                .await
            {
                tracing::warn!(
                    "Could not remove queue worker heartbeats for {} on shutdown: {err}",
                    self.config.worker_id
                );
            }
        }
        self.basic_cron.shutdown_all();
        Ok(WorkerRunReport {
            queues,
            jobs_taken: counts.jobs_taken.load(Ordering::SeqCst),
            runs_queued: counts.runs_queued.load(Ordering::SeqCst),
            unfinished,
        })
    }

    /// Has [`Self::run`] work `queue` too, for the jobs registered on it
    /// outside the catalog (a queue's consumer), when this process takes it.
    pub fn also_work(&self, queue: QueueName) {
        let mut also = self.also_worked.lock();
        if !also.contains(&queue) {
            also.push(queue);
        }
    }

    /// Has [`Self::run`] also drain raw `ou_jobs.queue` partition `raw_queue`
    /// whenever `parent_queue` is worked here, dispatching payloads without a
    /// `"jobName"` field to `default_job_name`.
    pub fn also_work_raw_queue(
        &self,
        raw_queue: &'static str,
        parent_queue: QueueName,
        default_job_name: &'static str,
    ) {
        crate::queue_inspector::register_inspector_raw_queue(raw_queue);
        let binding = crate::NamedQueueBinding {
            raw_queue,
            parent_queue,
            default_job_name,
        };
        let mut named = self.named_queues.lock();
        if !named.iter().any(|b| b.raw_queue == raw_queue) {
            named.push(binding);
        }
    }

    /// The queues [`Self::run`] works: those of the catalog's jobs, then those
    /// named with [`Self::also_work`], that this process takes.
    pub fn driven_queues(&self) -> Vec<QueueName> {
        let also = self.also_worked.lock().clone();
        let mut queues = SCHEDULE_CLAIMED_QUEUES.to_vec();
        queues.extend(
            also.into_iter()
                .filter(|queue| !SCHEDULE_CLAIMED_QUEUES.contains(queue)),
        );
        queues
            .into_iter()
            .filter(|queue| {
                !self.config.disable_queue_workers
                    && self.config.worker_queues.is_worked_here(*queue)
            })
            .collect()
    }

    /// What `/api/runtime-info` says of the workers: the queues this process
    /// works, the catalog's jobs it neither schedules nor runs (no executor
    /// here, or not ported: with the issue that tracks each), and those it
    /// runs that do less than Node's did, with what each leaves out.
    pub fn runtime_info(&self) -> Value {
        let queues: Vec<&str> = self
            .driven_queues()
            .into_iter()
            .map(QueueName::as_str)
            .collect();
        json!({
            "queuesWorked": queues,
            "unportedJobs": self.unported_jobs(),
            "partlyPortedJobs": self.partly_ported_jobs(),
        })
    }

    /// Renews this release's claim on each schedule it runs, as Node renews
    /// its claims every minute: how many it renewed.
    pub async fn refresh_schedule_claims(&self) -> usize {
        let ttl = Duration::from_millis(SCHEDULE_CLAIM_TTL_MS);
        let mut renewed = 0;
        let claimed = self
            .dictionary
            .active_schedules()
            .into_iter()
            .filter(|(_, (queue, _))| queue.is_schedule_claimed());
        for (job_name, (queue, _)) in claimed {
            let claim = self
                .process_registry
                .claim_schedule(queue, &job_name, &self.config.app_version, ttl)
                .await;
            renewed += usize::from(claim.is_ok());
        }
        renewed
    }

    /// Takes back `queue`'s stalled jobs and trims its finished ones, saying
    /// what stalled as Node's queue worker says it.
    pub async fn check_queue(&self, queue: QueueName) {
        let policy = queue.policy();
        match self
            .queue_backend
            .reclaim_stalled(queue, policy.max_stalled_count)
            .await
        {
            Ok(stalled) => stalled.iter().for_each(|job| say_stalled(queue, job)),
            Err(err) => say_queue_error(queue, &err),
        }
        match self
            .queue_backend
            .trim_finished(queue, &policy.retention)
            .await
        {
            Ok(_) => {}
            Err(err) => say_queue_error(queue, &err),
        }
    }

    /// Takes back a raw queue's stalled jobs and trims its finished/dead-letter
    /// rows using its parent queue's stall and retention policy (`#16141`).
    pub async fn check_raw_queue(&self, binding: crate::NamedQueueBinding) {
        let policy = binding.parent_queue.policy();
        match self
            .queue_backend
            .reclaim_raw_stalled(binding.raw_queue, policy.max_stalled_count)
            .await
        {
            Ok(stalled) => stalled
                .iter()
                .for_each(|job| say_stalled(binding.parent_queue, job)),
            Err(err) => say_queue_error(binding.parent_queue, &err),
        }
        match self
            .queue_backend
            .trim_raw_finished(binding.raw_queue, &policy.retention)
            .await
        {
            Ok(_) => {}
            Err(err) => say_queue_error(binding.parent_queue, &err),
        }
    }

    async fn work_queue(self: Arc<Self>, loop_ctx: QueueLoopContext) -> Vec<String> {
        let QueueLoopContext {
            queue,
            lease,
            wake,
            mut stop,
            counts,
            global_slots,
            claimed_tx,
        } = loop_ctx;
        let at_once = self.config.concurrency_for(queue).max(1);
        let look_again = queue
            .policy()
            .drain_delay_secs
            .map_or(DEFAULT_DRAIN_DELAY, Duration::from_secs);
        let mut running = JoinSet::new();
        let jobs = RunningJobs::default();
        let mut taken: u64 = 0;
        while stop.borrow().is_none() {
            while running.try_join_next().is_some() {}
            if running.len() >= at_once {
                tokio::select! {
                    _ = running.join_next() => {}
                    _ = stop.changed() => {}
                }
                continue;
            }
            let permit = match acquire_global_slot(&global_slots, &mut stop).await {
                Some(permit) => permit,
                None => break,
            };
            match claimed(self.claim_job(queue, lease)).await {
                Ok(Some(claimed)) => {
                    // If shutdown began while `claim_job` was in flight, immediately
                    // hand the job back instead of starting new work during drain (`#14396`).
                    if stop.borrow().is_some() {
                        drop(permit);
                        if let Err(err) = self
                            .queue_backend
                            .move_to_delayed(claimed.id, &self.config.worker_id, Duration::ZERO)
                            .await
                        {
                            tracing::warn!(
                                queue = queue.as_str(),
                                job_id = claimed.id,
                                error = %err,
                                "Could not hand back job claimed as shutdown began"
                            );
                        }
                        break;
                    }
                    if claimed
                        .payload
                        .get("isScheduledRun")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        if let Some(job_name) =
                            claimed.payload.get("jobName").and_then(Value::as_str)
                        {
                            let claimed_due = claimed
                                .payload
                                .get("dueAt")
                                .and_then(Value::as_str)
                                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                                .map(|dt| dt.with_timezone(&Utc));
                            let _ = claimed_tx.send((job_name.to_string(), claimed_due));
                        }
                    }
                    counts.jobs_taken.fetch_add(1, Ordering::SeqCst);
                    taken += 1;
                    let place = Running::start(&jobs, (claimed.id, taken), queue, &claimed);
                    running.spawn(Arc::clone(&self).run_job(queue, claimed, lease, place, permit));
                }
                Ok(None) => {
                    drop(permit);
                    let wait = self.time_to_look_again(queue, look_again).await;
                    wait_for_work(&wake, wait, &mut stop).await;
                }
                Err(err) => {
                    drop(permit);
                    say_queue_error(queue, &err);
                    wait_for_work(&wake, look_again, &mut stop).await;
                }
            }
        }
        let drain = stop.borrow().unwrap_or(Drain {
            deadline: Instant::now(),
            budget: Duration::ZERO,
        });
        while let Ok(Some(_)) = tokio::time::timeout_at(drain.deadline, running.join_next()).await {
        }
        let unfinished = describe_unfinished(queue, &jobs.lock());
        if !unfinished.is_empty() {
            tracing::warn!(
                "GracefulShutdown: handler \"QueueWorker:{}\" exceeded {}ms. Moving on.",
                queue.as_str(),
                drain.budget.as_millis()
            );
        }
        running.abort_all();
        while running.join_next().await.is_some() {}
        unfinished
    }

    async fn work_raw_queue(
        self: Arc<Self>,
        binding: crate::NamedQueueBinding,
        lease: Duration,
        wake: Arc<Notify>,
        mut stop: Stop,
        counts: Arc<Counts>,
        global_slots: Option<Arc<QueueJobSlots>>,
    ) -> Vec<String> {
        let queue = binding.parent_queue;
        let at_once = self.config.concurrency_for(queue).max(1);
        let look_again = queue
            .policy()
            .drain_delay_secs
            .map_or(DEFAULT_DRAIN_DELAY, Duration::from_secs);
        let mut running = JoinSet::new();
        let jobs = RunningJobs::default();
        let mut taken: u64 = 0;
        while stop.borrow().is_none() {
            while running.try_join_next().is_some() {}
            if running.len() >= at_once {
                tokio::select! {
                    _ = running.join_next() => {}
                    _ = stop.changed() => {}
                }
                continue;
            }
            let permit = match acquire_global_slot(&global_slots, &mut stop).await {
                Some(permit) => permit,
                None => break,
            };
            let claiming =
                self.queue_backend
                    .claim_raw_next(binding.raw_queue, &self.config.worker_id, lease);
            match claimed(claiming).await {
                Ok(Some(claimed)) => {
                    if stop.borrow().is_some() {
                        drop(permit);
                        if let Err(err) = self
                            .queue_backend
                            .move_to_delayed(claimed.id, &self.config.worker_id, Duration::ZERO)
                            .await
                        {
                            tracing::warn!(
                                queue = binding.raw_queue,
                                job_id = claimed.id,
                                error = %err,
                                "Could not hand back raw queue job claimed as shutdown began"
                            );
                        }
                        break;
                    }
                    counts.jobs_taken.fetch_add(1, Ordering::SeqCst);
                    taken += 1;
                    let place = Running::start(&jobs, (claimed.id, taken), queue, &claimed);
                    running.spawn(
                        Arc::clone(&self).run_raw_job(binding, claimed, lease, place, permit),
                    );
                }
                Ok(None) => {
                    drop(permit);
                    wait_for_work(&wake, look_again, &mut stop).await;
                }
                Err(err) => {
                    drop(permit);
                    say_queue_error(queue, &err);
                    wait_for_work(&wake, look_again, &mut stop).await;
                }
            }
        }
        let drain = stop.borrow().unwrap_or(Drain {
            deadline: Instant::now(),
            budget: Duration::ZERO,
        });
        while let Ok(Some(_)) = tokio::time::timeout_at(drain.deadline, running.join_next()).await {
        }
        let unfinished = describe_unfinished(queue, &jobs.lock());
        if !unfinished.is_empty() {
            tracing::warn!(
                "GracefulShutdown: handler \"QueueWorker:{}\" exceeded {}ms. Moving on.",
                binding.raw_queue,
                drain.budget.as_millis()
            );
        }
        running.abort_all();
        while running.join_next().await.is_some() {}
        unfinished
    }

    async fn run_raw_job(
        self: Arc<Self>,
        binding: crate::NamedQueueBinding,
        claimed: ClaimedJob,
        lease: Duration,
        place: Running,
        _permit: Option<OwnedSemaphorePermit>,
    ) {
        let queue = binding.parent_queue;
        let job_id = claimed.id;
        let lease_deadline = JobDeadline::none();
        let renew_every = (lease / 2).max(SHORTEST_LOOK_AGAIN);
        let mut renewals = tokio::time::interval_at(Instant::now() + renew_every, renew_every);
        let job = self.process_claimed_job_with_deadline(
            queue,
            claimed,
            Some(binding.default_job_name),
            Some(lease_deadline.clone()),
        );
        tokio::pin!(job);
        let mut lease_active = true;
        let ended: Result<JobProcessOutcome, WorkerError> = loop {
            tokio::select! {
                ended = &mut job => break ended,
                _ = renewals.tick(), if lease_active => {
                    lease_active = self
                        .renew_lock(queue, job_id, lease, &lease_deadline)
                        .await;
                }
            }
        };
        if let Err(err) = ended {
            say_queue_error(queue, &err);
        }
        drop(place);
    }

    /// How long a queue's worker that found no job waits before looking
    /// again: its `drainDelay`, or less when a queued job falls due sooner.
    async fn time_to_look_again(&self, queue: QueueName, look_again: Duration) -> Duration {
        let next = self.queue_backend.next_due_at(queue).await.ok().flatten();
        next.map_or(look_again, |due| {
            (due - Utc::now())
                .to_std()
                .unwrap_or(Duration::ZERO)
                .clamp(SHORTEST_LOOK_AGAIN, look_again.max(SHORTEST_LOOK_AGAIN))
        })
    }

    /// Runs a claimed job, renewing its lease every half of it until it ends;
    /// it keeps its `place` among its queue's running jobs until then.
    async fn run_job(
        self: Arc<Self>,
        queue: QueueName,
        claimed: ClaimedJob,
        lease: Duration,
        place: Running,
        _permit: Option<OwnedSemaphorePermit>,
    ) {
        let job_id = claimed.id;
        let lease_deadline = JobDeadline::none();
        let renew_every = (lease / 2).max(SHORTEST_LOOK_AGAIN);
        let mut renewals = tokio::time::interval_at(Instant::now() + renew_every, renew_every);
        let job = self.process_claimed_job_with_deadline(
            queue,
            claimed,
            None,
            Some(lease_deadline.clone()),
        );
        tokio::pin!(job);
        let mut lease_active = true;
        let ended: Result<JobProcessOutcome, WorkerError> = loop {
            tokio::select! {
                ended = &mut job => break ended,
                _ = renewals.tick(), if lease_active => {
                    lease_active = self
                        .renew_lock(queue, job_id, lease, &lease_deadline)
                        .await;
                }
            }
        };
        match ended {
            Ok(_) => {}
            Err(err) => say_queue_error(queue, &err),
        }
        drop(place);
    }

    /// Renews the row lease for `job_id`. Returns `false` when the lease was
    /// definitively lost (`Ok(false)`), immediately cancelling `lease_deadline`
    /// so non-cron handlers abort and the renewal loop exits (`#16143`).
    async fn renew_lock(
        &self,
        queue: QueueName,
        job_id: i64,
        lease: Duration,
        lease_deadline: &JobDeadline,
    ) -> bool {
        let renewed = self
            .queue_backend
            .renew_lease(job_id, &self.config.worker_id, lease)
            .await;
        match renewed {
            Ok(true) => true,
            Ok(false) => {
                tracing::error!(
                    "Queue worker error on {}: lost lock for job {job_id}; cancelling in-flight job",
                    queue.as_str()
                );
                crate::job_metrics::count_worker_error(queue);
                lease_deadline.end(DeadlineReason::LeaseLost(format!(
                    "Lost queue lease on {} for job {job_id}",
                    queue.as_str()
                )));
                false
            }
            Err(err) => {
                tracing::error!(
                    "Queue worker error on {}: could not renew lock for job {job_id}: {err}",
                    queue.as_str()
                );
                crate::job_metrics::count_worker_error(queue);
                true
            }
        }
    }

    async fn look_after_queue(
        self: Arc<Self>,
        queue: QueueName,
        every: Duration,
        mut stop: Stop,
    ) -> Vec<String> {
        loop {
            let _ = caught(self.check_queue(queue)).await;
            tokio::select! {
                () = tokio::time::sleep(every) => {}
                _ = stop.changed() => return Vec::new(),
            }
        }
    }

    async fn look_after_raw_queue(
        self: Arc<Self>,
        binding: crate::NamedQueueBinding,
        every: Duration,
        mut stop: Stop,
    ) -> Vec<String> {
        loop {
            let _ = caught(self.check_raw_queue(binding)).await;
            tokio::select! {
                () = tokio::time::sleep(every) => {}
                _ = stop.changed() => return Vec::new(),
            }
        }
    }

    /// Reads the queues' sizes for `queue.size` now, then every [`QUEUE_SIZES_READ_EVERY`],
    /// until the driver stops.
    async fn keep_queue_sizes(self: Arc<Self>, mut stop: Stop) -> Vec<String> {
        loop {
            tokio::select! {
                _ = caught(self.read_queue_sizes()) => {}
                _ = stop.changed() => return Vec::new(),
            }
            tokio::select! {
                () = tokio::time::sleep(QUEUE_SIZES_READ_EVERY) => {}
                _ = stop.changed() => return Vec::new(),
            }
        }
    }

    async fn keep_schedule_claims(self: Arc<Self>, every: Duration, mut stop: Stop) -> Vec<String> {
        loop {
            tokio::select! {
                () = tokio::time::sleep(every) => {
                    let _ = caught(self.refresh_schedule_claims()).await;
                }
                _ = stop.changed() => return Vec::new(),
            }
        }
    }

    async fn keep_queue_worker_heartbeats(
        self: Arc<Self>,
        queues: Vec<QueueName>,
        every: Duration,
        ttl: Duration,
        mut stop: Stop,
    ) -> Vec<String> {
        loop {
            tokio::select! {
                () = tokio::time::sleep(every) => {
                    let heartbeat = self.process_registry.heartbeat_queue_workers(
                        &queues,
                        &self.config.worker_id,
                        &self.config.app_version,
                        ttl,
                    );
                    if let Ok(Err(err)) = caught(heartbeat).await {
                        tracing::warn!(
                            "Could not refresh queue worker heartbeats for {}: {err}",
                            self.config.worker_id
                        );
                    }
                }
                _ = stop.changed() => return Vec::new(),
            }
        }
    }

    /// Queues each schedule's next run ahead of time, wakes its queue's worker
    /// when it falls due, and waits until the due run is claimed (or the queue
    /// drains) before queueing the run after it — preventing pile-up during
    /// worker overload (`#14409`).
    async fn queue_due_runs(
        self: Arc<Self>,
        wakes: Wakes,
        mut stop: Stop,
        counts: Arc<Counts>,
        mut claimed_rx: mpsc::UnboundedReceiver<(String, Option<DateTime<Utc>>)>,
    ) -> Vec<String> {
        let mut schedules: Vec<Schedule> = self
            .dictionary
            .active_schedules()
            .into_iter()
            .filter(|(_, (queue, _))| wakes.contains_key(queue))
            .filter_map(|(job_name, (queue, schedule))| {
                CronExpression::parse(&schedule).ok().map(|expr| Schedule {
                    job_name,
                    queue,
                    expr,
                    due: None,
                    awaiting_claim: false,
                })
            })
            .collect();
        loop {
            if stop.borrow().is_some() {
                return Vec::new();
            }
            // Drain any pending scheduled-run claim notifications first.
            while let Ok((claimed_job, claimed_due)) = claimed_rx.try_recv() {
                let now = Utc::now();
                for schedule in schedules.iter_mut().filter(|s| s.job_name == claimed_job) {
                    let matched_due = claimed_due.is_some() && schedule.due == claimed_due;
                    schedule.awaiting_claim = false;
                    if matched_due || schedule.due.is_none_or(|due| due <= now) {
                        self.queue_next_run(schedule, now, &counts).await;
                    }
                }
            }
            let now = Utc::now();
            // Batch-check only the specific awaiting due-run keys per queue (at most
            // one query per queue instead of per-schedule global backlog_size counts,
            // preventing HA cron starvation when unrelated jobs occupy the queue, #16585).
            let mut awaiting_keys_by_queue: BTreeMap<QueueName, Vec<String>> = BTreeMap::new();
            for schedule in &schedules {
                if let Some(due) = schedule.due {
                    if due <= now && schedule.awaiting_claim {
                        awaiting_keys_by_queue
                            .entry(schedule.queue)
                            .or_default()
                            .push(due_run_key(&schedule.job_name, due));
                    }
                }
            }
            let mut pending_by_queue: BTreeMap<QueueName, Option<HashSet<String>>> =
                BTreeMap::new();
            for (queue, keys) in awaiting_keys_by_queue {
                match self.queue_backend.pending_due_run_keys(queue, &keys).await {
                    Ok(pending) => {
                        pending_by_queue.insert(queue, Some(pending));
                    }
                    Err(err) => {
                        tracing::warn!(
                            queue = queue.as_str(),
                            error = %err,
                            "Could not check pending due-run keys; keeping awaiting schedules until next tick"
                        );
                        pending_by_queue.insert(queue, None);
                    }
                }
            }

            for schedule in schedules
                .iter_mut()
                .filter(|s| s.due.is_none_or(|due| due <= now))
            {
                if stop.borrow().is_some() {
                    return Vec::new();
                }
                let Some(due) = schedule.due else {
                    schedule.awaiting_claim = false;
                    self.queue_next_run(schedule, now, &counts).await;
                    continue;
                };
                if !schedule.awaiting_claim {
                    // The queued run just fell due: wake its worker and wait for
                    // it to be claimed before enqueuing another run.
                    wakes[&schedule.queue].notify_one();
                    schedule.awaiting_claim = true;
                } else {
                    let key = due_run_key(&schedule.job_name, due);
                    let no_longer_queued = pending_by_queue
                        .get(&schedule.queue)
                        .and_then(Option::as_ref)
                        .is_some_and(|pending| !pending.contains(&key));
                    if no_longer_queued {
                        // This schedule's due run is no longer queued (e.g. another
                        // replica claimed it), so advance even if unrelated jobs remain
                        // on the queue.
                        schedule.awaiting_claim = false;
                        self.queue_next_run(schedule, now, &counts).await;
                    } else {
                        // This schedule's own due run is still queued (or DB check failed):
                        // wake the worker without piling up another copy (`#14409`).
                        wakes[&schedule.queue].notify_one();
                    }
                }
            }
            let wait = next_wait(&schedules);
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                Some((claimed_job, claimed_due)) = claimed_rx.recv() => {
                    if stop.borrow().is_some() {
                        return Vec::new();
                    }
                    let now = Utc::now();
                    for schedule in schedules.iter_mut().filter(|s| s.job_name == claimed_job) {
                        let matched_due = claimed_due.is_some() && schedule.due == claimed_due;
                        schedule.awaiting_claim = false;
                        if matched_due || schedule.due.is_none_or(|due| due <= now) {
                            self.queue_next_run(schedule, now, &counts).await;
                        }
                    }
                }
                _ = stop.changed() => return Vec::new(),
            }
        }
    }

    /// Queues the run of `schedule` due next after `now` (or after the run it
    /// queued last, if that is later), unless one is queued for that time.
    async fn queue_next_run(&self, schedule: &mut Schedule, now: DateTime<Utc>, counts: &Counts) {
        let after = schedule.due.map_or(now, |due| due.max(now));
        schedule.due = None;
        schedule.awaiting_claim = false;
        let Some(due) = schedule.expr.next_after(after) else {
            return;
        };
        match self
            .queue_backend
            .enqueue_due_run(schedule.queue, &schedule.job_name, due)
            .await
        {
            Ok(queued) => {
                counts
                    .runs_queued
                    .fetch_add(u64::from(queued), Ordering::SeqCst);
                schedule.due = Some(due);
            }
            Err(err) => tracing::error!(
                "Could not queue the run of {} due at {due}: {err}",
                schedule.job_name
            ),
        }
    }
}

/// Acquires a process-wide concurrency permit when `global_slots` is enabled,
/// returning `None` if shutdown begins before a permit becomes available.
struct ActiveGuard(Arc<AtomicBool>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct QueueJobSlots {
    semaphore: Arc<Semaphore>,
    capacity: usize,
    waiting: AtomicUsize,
}

struct WaitingSlotGuard<'a>(&'a AtomicUsize);

impl Drop for WaitingSlotGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl QueueJobSlots {
    fn new(capacity: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(capacity)),
            capacity,
            waiting: AtomicUsize::new(0),
        }
    }

    fn snapshot(&self) -> QueueJobConnectionsSnapshot {
        let running = self
            .capacity
            .saturating_sub(self.semaphore.available_permits());
        let waiting = self.waiting.load(Ordering::Acquire);
        QueueJobConnectionsSnapshot {
            running: u64::try_from(running).unwrap_or(u64::MAX),
            waiting: u64::try_from(waiting).unwrap_or(u64::MAX),
        }
    }
}

async fn acquire_global_slot(
    global_slots: &Option<Arc<QueueJobSlots>>,
    stop: &mut Stop,
) -> Option<Option<OwnedSemaphorePermit>> {
    let Some(slots) = global_slots else {
        return Some(None);
    };
    if let Ok(permit) = Arc::clone(&slots.semaphore).try_acquire_owned() {
        return Some(Some(permit));
    }
    slots.waiting.fetch_add(1, Ordering::AcqRel);
    let _waiting = WaitingSlotGuard(&slots.waiting);
    tokio::select! {
        res = Arc::clone(&slots.semaphore).acquire_owned() => res.ok().map(Some),
        _ = stop.changed() => None,
    }
}

/// How long the scheduler sleeps: until the next run it queued falls due, or
/// a while where a schedule has none queued or is awaiting claim under load.
fn next_wait(schedules: &[Schedule]) -> Duration {
    let now = Utc::now();
    schedules
        .iter()
        .map(|schedule| {
            if schedule.awaiting_claim {
                QUEUE_RUN_AGAIN_AFTER
            } else {
                match schedule.due {
                    Some(due) => (due - now).to_std().unwrap_or(Duration::ZERO),
                    None => QUEUE_RUN_AGAIN_AFTER,
                }
            }
        })
        .min()
        .unwrap_or(QUEUE_RUN_AGAIN_AFTER)
}

/// BullMQ's `stalledInterval`, as Node's queue worker sets it.
fn stalled_interval(lock: Duration) -> Duration {
    if lock >= Duration::from_secs(120) {
        Duration::from_secs(120)
    } else {
        Duration::from_secs(60)
    }
}

/// Wakes the worker of each queue heard named, until the driver stops.
async fn wake_queues(
    heard: Option<mpsc::Receiver<String>>,
    wakes: Wakes,
    raw_wakes: RawWakes,
    mut stop: Stop,
) -> Vec<String> {
    let Some(mut heard) = heard else {
        return Vec::new();
    };
    loop {
        tokio::select! {
            Some(name) = heard.recv() => {
                wake_queue(&wakes, &name);
                if let Some(wake) = raw_wakes.get(name.as_str()) {
                    wake.notify_one();
                }
            }
            _ = stop.changed() => return Vec::new(),
        }
    }
}

fn wake_queue(wakes: &Wakes, name: &str) {
    wakes
        .iter()
        .filter(|(queue, _)| queue.as_str() == name)
        .for_each(|(_, wake)| wake.notify_one());
}

async fn wait_for_work(wake: &Notify, wait: Duration, stop: &mut Stop) {
    tokio::select! {
        () = wake.notified() => {}
        () = tokio::time::sleep(wait) => {}
        _ = stop.changed() => {}
    }
}

/// The jobs still running, as Node names them, by job id.
fn describe_unfinished(queue: QueueName, jobs: &BTreeMap<(i64, u64), RunningJob>) -> Vec<String> {
    jobs.iter()
        .map(|((id, _), job)| {
            format!(
                "{}/{} (job {id}, {} s in)",
                queue.as_str(),
                job.job_name,
                job.started.elapsed().as_secs()
            )
        })
        .collect()
}

/// Node's line saying which queue workers now take jobs.
fn workers_started_words(queues: &[QueueName], config: &WorkerConfig) -> String {
    let each: Vec<String> = queues
        .iter()
        .map(|queue| {
            format!(
                "{} ({} at once)",
                queue.as_str(),
                config.concurrency_for(*queue)
            )
        })
        .collect();
    let in_all: usize = queues
        .iter()
        .map(|queue| config.concurrency_for(*queue))
        .sum();
    format!(
        "Queue workers now take jobs: {}. This process runs up to {in_all} jobs at once in all.",
        each.join(", ")
    )
}

fn say_stalled(queue: QueueName, job: &StalledJob) {
    if job.failed {
        crate::say_job_failed(queue, &job.job_name, job.id, STALLED_TOO_OFTEN);
    } else {
        tracing::warn!(
            "Queue job stalled: {} (job {}, previous state: active)",
            queue.as_str(),
            job.id
        );
        crate::job_metrics::count_stalled(queue);
    }
}

/// What `claiming` took, a panic in it an error to try again after: a job that cannot be read
/// must not end the loop that takes the others.
async fn claimed(
    claiming: impl Future<Output = Result<Option<ClaimedJob>, WorkerError>>,
) -> Result<Option<ClaimedJob>, WorkerError> {
    caught(claiming)
        .await
        .unwrap_or_else(|panicked| Err(WorkerError::Queue(panicked.to_string())))
}

fn say_queue_error(queue: QueueName, err: &WorkerError) {
    tracing::error!("Queue worker error on {}:", queue.as_str());
    tracing::error!("{err}");
    crate::job_metrics::count_worker_error(queue);
}

/// The payload of scheduled job `job_name`'s run due at `due_at`.
pub(crate) fn due_run_payload(job_name: &str, due_at: DateTime<Utc>) -> Value {
    json!({
        "jobName": job_name,
        "isScheduledRun": true,
        "dueAt": due_at.to_rfc3339(),
        "data": {},
    })
}

/// The name of the job `payload` runs.
pub(crate) fn job_name_of(payload: &Value) -> String {
    payload
        .get("jobName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or("unknown")
        .to_string()
}

/// The name of the job `payload` runs on `queue`: explicit `jobName` when set,
/// else the queue name on non-schedule-claimed consumer queues (`MarketingEvent`,
/// `AuditLogWrite`, `Telemetry`, `SessionReplay`, `AIInvestigation`,
/// `RecordCreatedFollowUp`), else `"unknown"`.
pub(crate) fn job_name_of_on(queue: QueueName, payload: &Value) -> String {
    payload
        .get("jobName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if queue.is_schedule_claimed() {
                "unknown".to_string()
            } else {
                queue.as_str().to_string()
            }
        })
}

/// How often the job `payload` runs stalled.
pub(crate) fn stalled_count(payload: &Value) -> i64 {
    payload
        .get("stalledCounter")
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cron::{FnJobHandler, WorkerJobContext};
    use crate::runtime::WorkerConfig;
    use ou_config::EnvSource;
    use ou_jobs::EnqueueJob;
    use ou_runtime::app_metrics::database::{
        QUEUE_JOB_CONNECTIONS_RUNNING, QUEUE_JOB_CONNECTIONS_WAITING,
    };
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn raw_queue_driver_renew_lock_unfinished_drain_and_helpers() {
        let mut env = EnvSource::new();
        env.set("WORKER_QUEUES", "Worker");
        let cfg = WorkerConfig::from_env(&env);
        let rt = Arc::new(WorkerRuntime::in_memory(cfg));
        let opened = rt.open_boot_gate(true, true);
        assert!(opened.is_ok());

        let ran = Arc::new(AtomicUsize::new(0));
        let slow_started = Arc::new(Notify::new());
        let slow_release = Arc::new(Notify::new());
        let ran_clone = Arc::clone(&ran);
        let started_clone = Arc::clone(&slow_started);
        let release_clone = Arc::clone(&slow_release);

        rt.dictionary().register_handler(
            "RawDriverTestJob",
            Some(5_000),
            FnJobHandler::new("RawDriverTestJob", move |ctx: WorkerJobContext| {
                let ran_clone = Arc::clone(&ran_clone);
                let started_clone = Arc::clone(&started_clone);
                let release_clone = Arc::clone(&release_clone);
                async move {
                    ran_clone.fetch_add(1, Ordering::SeqCst);
                    if ctx.payload.get("slow").and_then(Value::as_bool) == Some(true) {
                        started_clone.notify_one();
                        release_clone.notified().await;
                    }
                    Ok(())
                }
            }),
        );
        rt.also_work_raw_queue("raw-driver-test", QueueName::Worker, "RawDriverTestJob");

        // Enqueue a fast raw job + a slow raw job on the auxiliary raw queue.
        let fast_id = rt
            .queue_backend()
            .enqueue(&EnqueueJob {
                queue: "raw-driver-test".to_string(),
                payload: json!({ "slow": false }),
                priority: 10,
                max_attempts: 2,
                delay: Duration::ZERO,
                idempotency_key: None,
                waiting_dedup_key: None,
            })
            .await;
        assert!(fast_id.is_ok());
        let slow_id = rt
            .queue_backend()
            .enqueue(&EnqueueJob {
                queue: "raw-driver-test".to_string(),
                payload: json!({ "slow": true }),
                priority: 5,
                max_attempts: 2,
                delay: Duration::ZERO,
                idempotency_key: None,
                waiting_dedup_key: None,
            })
            .await;
        assert!(slow_id.is_ok());

        // Also enqueue a delayed job on QueueName::Worker to exercise time_to_look_again.
        let _ = rt
            .queue_backend()
            .enqueue(&EnqueueJob {
                queue: QueueName::Worker.as_str().to_string(),
                payload: json!({ "jobName": "RawDriverTestJob", "slow": false }),
                priority: 0,
                max_attempts: 1,
                delay: Duration::from_millis(200),
                idempotency_key: None,
                waiting_dedup_key: None,
            })
            .await;
        let look = rt
            .time_to_look_again(QueueName::Worker, Duration::from_secs(10))
            .await;
        assert!(look <= Duration::from_secs(1));

        // Run the driver with a 200ms lease (renews at 100ms) and 40ms drain; shut down at 130ms
        // while the slow raw job is still blocked on `slow_release` so both lease renewal and
        // unfinished-job drain warning fire deterministically under any CPU load.
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let settings = DriverSettings {
            drain: Duration::from_millis(40),
            claim_refresh_every: Duration::from_secs(30),
            stalled_check_every: Some(Duration::from_millis(500)),
            lock_duration: Some(Duration::from_millis(200)),
            max_concurrent_jobs: Some(2),
        };
        let driver_rt = Arc::clone(&rt);
        let handle = tokio::spawn(async move {
            driver_rt
                .run(settings, async move {
                    let _ = stop_rx.await;
                })
                .await
        });

        // Wait until the slow raw job is running and at least one renewal tick (~100ms) has happened.
        slow_started.notified().await;
        tokio::time::sleep(Duration::from_millis(130)).await;
        let _ = stop_tx.send(());
        let report = handle.await;
        assert!(report.is_ok());
        if let Ok(Ok(rep)) = report {
            assert!(rep.jobs_taken >= 2);
            assert!(!rep.unfinished.is_empty());
        }
        slow_release.notify_waiters();
        assert!(ran.load(Ordering::SeqCst) >= 2);

        // check_raw_queue directly + renew_lock lost-lease cancellation
        rt.check_raw_queue(crate::NamedQueueBinding {
            raw_queue: "raw-driver-test",
            parent_queue: QueueName::Worker,
            default_job_name: "RawDriverTestJob",
        })
        .await;
        let lease_dl = JobDeadline::none();
        assert!(
            !rt.renew_lock(
                QueueName::Worker,
                999_999,
                Duration::from_secs(5),
                &lease_dl
            )
            .await
        );
        assert!(lease_dl.has_passed());

        // Helper branches: say_stalled (failed & active), say_queue_error, job_name_of_on
        say_stalled(
            QueueName::Worker,
            &StalledJob {
                id: 1,
                job_name: "Demo".to_string(),
                failed: true,
            },
        );
        say_stalled(
            QueueName::Worker,
            &StalledJob {
                id: 2,
                job_name: "Demo".to_string(),
                failed: false,
            },
        );
        say_queue_error(
            QueueName::Worker,
            &WorkerError::Queue("transient".to_string()),
        );
        assert_eq!(job_name_of_on(QueueName::Worker, &json!({})), "unknown");
        assert_eq!(
            job_name_of_on(QueueName::Telemetry, &json!({})),
            QueueName::Telemetry.as_str()
        );
        assert_eq!(
            job_name_of_on(QueueName::Telemetry, &json!({ "jobName": "Custom" })),
            "Custom"
        );
    }

    #[tokio::test]
    async fn queue_job_slots_reports_running_and_waiting_connections() {
        let slots = Arc::new(QueueJobSlots::new(1));
        let slots_for_gauge = Arc::clone(&slots);
        ou_runtime::app_metrics::database::observe_queue_job_connections(move || {
            Some(slots_for_gauge.snapshot())
        });
        let (_stop_tx, mut stop_rx) = watch::channel(None);

        assert_eq!(
            QUEUE_JOB_CONNECTIONS_RUNNING.read_now(),
            vec![(0.0, vec![])]
        );
        assert_eq!(
            QUEUE_JOB_CONNECTIONS_WAITING.read_now(),
            vec![(0.0, vec![])]
        );

        let first = acquire_global_slot(&Some(Arc::clone(&slots)), &mut stop_rx)
            .await
            .flatten();
        assert!(first.is_some());
        assert_eq!(
            QUEUE_JOB_CONNECTIONS_RUNNING.read_now(),
            vec![(1.0, vec![])]
        );
        assert_eq!(
            QUEUE_JOB_CONNECTIONS_WAITING.read_now(),
            vec![(0.0, vec![])]
        );

        let waiting_slots = Arc::clone(&slots);
        let mut waiter_stop = stop_rx.clone();
        let waiter = tokio::spawn(async move {
            acquire_global_slot(&Some(waiting_slots), &mut waiter_stop)
                .await
                .flatten()
        });
        tokio::task::yield_now().await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while slots.snapshot().waiting == 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            QUEUE_JOB_CONNECTIONS_RUNNING.read_now(),
            vec![(1.0, vec![])]
        );
        assert_eq!(
            QUEUE_JOB_CONNECTIONS_WAITING.read_now(),
            vec![(1.0, vec![])]
        );

        drop(first);
        let second = waiter.await.ok().flatten();
        assert!(second.is_some());
        assert_eq!(
            QUEUE_JOB_CONNECTIONS_RUNNING.read_now(),
            vec![(1.0, vec![])]
        );
        assert_eq!(
            QUEUE_JOB_CONNECTIONS_WAITING.read_now(),
            vec![(0.0, vec![])]
        );

        drop(second);
        assert_eq!(
            QUEUE_JOB_CONNECTIONS_RUNNING.read_now(),
            vec![(0.0, vec![])]
        );
        assert_eq!(
            QUEUE_JOB_CONNECTIONS_WAITING.read_now(),
            vec![(0.0, vec![])]
        );
    }
}
