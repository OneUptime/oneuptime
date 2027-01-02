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
//!   queued. All of that is by the database's clock, whatever this server's
//!   says ([`crate::queue_clock`]). A run is keyed by its job and due time, so
//!   however many replicas queue it there is one; one whose time passed as it
//!   was being queued is queued for at once, unless there was one. A run that
//!   falls due while no worker runs is run once, late, as BullMQ runs it. While
//!   workers of a Node release still run beside this server, it leaves the
//!   schedules to them ([`NodeWorkers`](crate::bullmq_cutover::NodeWorkers)).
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
//!
//! No loop waits for ever for the database: each statement has a limit of its own, after which
//! the loop says so in the log and goes on (#17633). One that stands still all the same is told
//! of in the log.

use crate::execution::{DeadlineReason, JobDeadline, SCHEDULE_CLAIM_TTL_MS};
use crate::queue_backends::{
    answered_within, due_run_key, QUICK_ANSWER_LIMIT, RENEWED_AGAIN_AFTER, STATEMENT_LIMIT,
};
use crate::queues::{QueueName, SCHEDULE_CLAIMED_QUEUES};
use crate::{JobProcessOutcome, WorkerConfig, WorkerError, WorkerRuntime};
use chrono::{DateTime, Utc};
use ou_config::json_memory;
use ou_jobs::ClaimedJob;
use ou_model_hooks::cron::CronExpression;
use ou_runtime::faults::{caught, essential};
use ou_runtime::job_places::{JobPlace, JobPlaces};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch, Notify};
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

/// The longest the scheduler goes without a look at the queue's clock, which may be set back.
const LOOK_AT_CLOCK_WITHIN: Duration = Duration::from_secs(60);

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

/// How much of the server's memory the data of a queue's running jobs takes before large ones
/// wait (`128 MiB`).
const LARGE_JOBS_WAIT_FROM: usize = 128 * 1024 * 1024;

/// How often the log says that a queue's large jobs wait.
const LARGE_JOBS_TOLD_EVERY: Duration = Duration::from_secs(60);

/// How long a queue's worker waits before it looks for small jobs again.
const LOOK_FOR_SMALL_AGAIN: Duration = Duration::from_secs(1);

/// How long a queue's worker waits before it looks again for a job of a project that runs fewer
/// than its share.
const LOOK_FOR_OTHERS_AGAIN: Duration = Duration::from_secs(1);

/// The queues whose jobs page people and decide whether to, in the order they get places of
/// their own among the jobs that may run at once: nothing another queue runs keeps them waiting
/// (Node gave paging a queue of its own for the same reason, #11749).
const COME_FIRST: [QueueName; 3] = [
    QueueName::WorkerCritical,
    QueueName::WorkerNotifications,
    QueueName::MonitorIngest,
];

/// How often the queues' sizes are read for `queue.size`.
const QUEUE_SIZES_READ_EVERY: Duration = Duration::from_secs(30);

/// How long a round of one of the loops may take before the log says that it stands still.
const STANDS_STILL_AFTER: Duration = Duration::from_secs(3 * 60);

/// How often the rounds are looked at for that.
const ROUNDS_LOOKED_AT_EVERY: Duration = Duration::from_secs(60);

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
    /// How many jobs of all queues may use the database at once, where that is bounded
    /// (`#14409`). A job that waits for something else does not count ([`JobPlaces`]).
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

    /// Lets `max` jobs of all queues of this process use the database at once (`#14409`).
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
    places: Option<Arc<JobPlaces>>,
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

/// Which jobs a queue's worker takes beside those it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobsToTake {
    Any,
    /// Those with little data: the running ones have much. The others wait in the queue, where
    /// they take none of the server's memory.
    Small,
    None,
}

/// Whose jobs a queue's worker takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OfProjects {
    All,
    /// Those that run fewer of the queue's jobs than one project's share
    /// ([`QueueName::max_per_project_for`]), and fewer than this.
    BelowShare(usize),
}

/// The slots of a queue that are kept for projects with fewer running jobs than their share
/// ([`QueueName::kept_for_others`]). The fewer of them are left, the fewer a project may run that
/// gets one: several projects together do not fill them, and the last is for one that runs none.
#[derive(Debug)]
struct KeptSlots {
    at_once: usize,
    kept: usize,
    /// When none of those projects had a job waiting. To look for one goes over all that the
    /// others have waiting, so it is not done for every job.
    none_waited_at: Option<Instant>,
}

impl KeptSlots {
    const fn of(queue: QueueName, at_once: usize) -> Self {
        Self {
            at_once,
            kept: queue.kept_for_others(at_once),
            none_waited_at: None,
        }
    }

    /// Whose job goes beside `running` others. An error says in how long to ask again: only slots
    /// that are kept are left, and nobody waited for them a moment ago.
    fn next(&self, running: usize) -> Result<OfProjects, Duration> {
        if self.kept == 0 {
            return Ok(OfProjects::All);
        }
        let asked = self.none_waited_at.map_or(Duration::MAX, |at| at.elapsed());
        let left = if self.kept < self.at_once {
            self.at_once.saturating_sub(running)
        } else {
            self.at_once
        };
        match LOOK_FOR_OTHERS_AGAIN.checked_sub(asked) {
            None => Ok(OfProjects::BelowShare(left)),
            Some(_) if running + self.kept < self.at_once => Ok(OfProjects::All),
            Some(wait) => Err(wait),
        }
    }

    /// Notes that none waited `of` them. Whether other projects may have one.
    fn none_waited(&mut self, of: OfProjects) -> bool {
        let others_may = of != OfProjects::All && self.kept < self.at_once;
        if others_may {
            self.none_waited_at = Some(Instant::now());
        }
        others_may
    }
}

/// A job a queue's worker runs.
#[derive(Debug)]
struct RunningJob {
    job_name: String,
    started: Instant,
    /// About what its data takes in memory.
    data_bytes: usize,
    /// Whether it was taken as a small one, while large ones had to wait.
    is_beside_large: bool,
    /// Ends when its lease is lost.
    lease: JobDeadline,
}

/// The jobs a queue's worker runs, by job id and the order it took them.
type RunningJobs = Arc<Mutex<BTreeMap<(i64, u64), RunningJob>>>;

/// A job's place among those its queue's worker runs, given up when its
/// task ends, however it ends.
#[derive(Debug)]
struct Running {
    jobs: RunningJobs,
    key: (i64, u64),
    lease: JobDeadline,
}

impl Running {
    fn start(
        jobs: &RunningJobs,
        key: (i64, u64),
        queue: QueueName,
        claimed: &ClaimedJob,
        taken_of: JobsToTake,
    ) -> Self {
        let lease = JobDeadline::none();
        let job = RunningJob {
            job_name: job_name_of_on(queue, &claimed.payload),
            started: Instant::now(),
            data_bytes: json_memory(&claimed.payload),
            is_beside_large: taken_of == JobsToTake::Small,
            lease: lease.clone(),
        };
        jobs.lock().insert(key, job);
        Self {
            jobs: Arc::clone(jobs),
            key,
            lease,
        }
    }
}

/// Which jobs a queue's worker may take beside `jobs`. The small ones it took while large ones had
/// to wait may have as much data together as the others, so that a large one never holds them up.
fn jobs_to_take(jobs: &RunningJobs) -> JobsToTake {
    let (mut all, mut beside_large) = (0_usize, 0_usize);
    for job in jobs.lock().values() {
        all = all.saturating_add(job.data_bytes);
        if job.is_beside_large {
            beside_large = beside_large.saturating_add(job.data_bytes);
        }
    }
    if all < LARGE_JOBS_WAIT_FROM {
        JobsToTake::Any
    } else if beside_large < LARGE_JOBS_WAIT_FROM {
        JobsToTake::Small
    } else {
        JobsToTake::None
    }
}

/// Says in the log that large jobs of `queue` wait, now and then while they do.
fn say_large_jobs_wait(queue: &str, takes: JobsToTake, told: &mut Option<Instant>) {
    let is_told = told.is_some_and(|at| at.elapsed() < LARGE_JOBS_TOLD_EVERY);
    if takes == JobsToTake::Any || is_told {
        return;
    }
    *told = Some(Instant::now());
    tracing::info!(
        "Queue {queue}: the jobs that run have more than {} MB of data. Others with much data wait until some have ended.",
        LARGE_JOBS_WAIT_FROM / 1024 / 1024
    );
}

/// Whether job `job_id`, just claimed, is one this process still runs. Its lease lapsed while
/// the database was away, so it was queued again and claimed here again. The run there is goes
/// on, and the claim is its lease: a second run would do everything twice.
fn is_running_still(jobs: &RunningJobs, queue: QueueName, job_id: i64) -> bool {
    let is_running = jobs
        .lock()
        .range((job_id, 0)..=(job_id, u64::MAX))
        .any(|(_, job)| !job.lease.has_passed());
    if is_running {
        tracing::warn!(
            "Queue {}: job {job_id} was queued again while it still runs here. It goes on, and is not started a second time.",
            queue.as_str()
        );
    }
    is_running
}

/// The rounds of the driver's loops that are under way, and since when. In a round a loop asks
/// the database for a job, or queues the next runs: a matter of moments.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rounds(Arc<Mutex<BTreeMap<String, Instant>>>);

impl Rounds {
    fn begin(&self, of: String) -> Round {
        self.0.lock().insert(of.clone(), Instant::now());
        Round {
            rounds: self.clone(),
            of,
        }
    }

    /// Says in the log which loops have been at one round for longer than
    /// [`STANDS_STILL_AFTER`]: how many.
    fn say_who_stands_still(&self) -> usize {
        let rounds = self.0.lock();
        let mut standing = 0;
        for (of, since) in rounds.iter() {
            let minutes = since.elapsed().as_secs() / 60;
            if since.elapsed() >= STANDS_STILL_AFTER {
                standing += 1;
                tracing::error!(
                    "{of} has stood still for {minutes} minutes, and jobs wait. The lines before this one say what for: most often PostgreSQL does not answer. If it does and this goes on, restart this server."
                );
            }
        }
        standing
    }
}

/// A round of one of the driver's loops, over when it is dropped.
#[derive(Debug)]
struct Round {
    rounds: Rounds,
    of: String,
}

impl Drop for Round {
    fn drop(&mut self) {
        self.rounds.0.lock().remove(&self.of);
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
        if !self.is_boot_gate_open() {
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
            if let Err(err) = self.heartbeat(&queues, heartbeat_ttl).await {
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
        let places = settings
            .max_concurrent_jobs
            .map(|all| Arc::new(JobPlaces::new(all, &COME_FIRST.map(QueueName::as_str))));
        if let Some(places) = &places {
            places.observe();
        }
        let (claimed_tx, claimed_rx) = mpsc::unbounded_channel::<(String, Option<DateTime<Utc>>)>();
        let mut tasks = JoinSet::new();
        tasks.spawn(wake_queues(
            self.queue_backend.job_wakeups().await,
            Arc::clone(&wakes),
            Arc::clone(&raw_wakes),
            stop.clone(),
        ));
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
                    places: places.clone(),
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
                    places.clone(),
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
        tasks.spawn(watch_rounds(self.rounds.clone(), stop.clone()));
        tasks.spawn(Arc::clone(&self).keep_schedule_claims(settings.claim_refresh_every, stop));

        shutdown.await;
        self.shutdown_begun.send_replace(true);
        self.shutdown.end(DeadlineReason::Shutdown(
            "The server is shutting down. The next run carries on with what is left.".to_string(),
        ));
        let _ = stop_all.send(Some(Drain {
            deadline: Instant::now() + settings.drain,
            budget: settings.drain,
        }));
        let mut unfinished = Vec::new();
        while let Some(ended) = tasks.join_next().await {
            unfinished.extend(ended.unwrap_or_default());
        }
        if !queues.is_empty() {
            let registry = &self.process_registry;
            let removing = registry.remove_queue_worker(&queues, &self.config.worker_id);
            let removing = async { removing.await.map_err(WorkerError::Queue) };
            if let Err(err) = answered_within(QUICK_ANSWER_LIMIT, removing).await {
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

    /// What `/api/runtime-info` says of the workers: the queues this process works.
    pub fn runtime_info(&self) -> Value {
        let queues: Vec<&str> = self
            .driven_queues()
            .into_iter()
            .map(QueueName::as_str)
            .collect();
        json!({ "queuesWorked": queues })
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
            let claim = self.process_registry.claim_schedule(
                queue,
                &job_name,
                &self.config.app_version,
                ttl,
            );
            let claim = async { claim.await.map_err(WorkerError::Queue) };
            renewed += usize::from(answered_within(STATEMENT_LIMIT, claim).await.is_ok());
        }
        renewed
    }

    /// Takes back `queue`'s stalled jobs and trims its finished ones, saying
    /// what stalled as Node's queue worker says it.
    pub async fn check_queue(&self, queue: QueueName) {
        let policy = queue.policy();
        let reclaiming = self
            .queue_backend
            .reclaim_stalled(queue, policy.max_stalled_count);
        match answered_within(STATEMENT_LIMIT, reclaiming).await {
            Ok(stalled) => stalled.iter().for_each(|job| say_stalled(queue, job)),
            Err(err) => say_queue_error(queue, &err),
        }
        let trimming = self.queue_backend.trim_finished(queue, &policy.retention);
        match answered_within(STATEMENT_LIMIT, trimming).await {
            Ok(_) => {}
            Err(err) => say_queue_error(queue, &err),
        }
    }

    /// Takes back a raw queue's stalled jobs and trims its finished/dead-letter
    /// rows using its parent queue's stall and retention policy (`#16141`).
    pub async fn check_raw_queue(&self, binding: crate::NamedQueueBinding) {
        let policy = binding.parent_queue.policy();
        let reclaiming = self
            .queue_backend
            .reclaim_raw_stalled(binding.raw_queue, policy.max_stalled_count);
        match answered_within(STATEMENT_LIMIT, reclaiming).await {
            Ok(stalled) => stalled
                .iter()
                .for_each(|job| say_stalled(binding.parent_queue, job)),
            Err(err) => say_queue_error(binding.parent_queue, &err),
        }
        let queueing = self.queue_backend.queue_lists_left(binding.raw_queue);
        match answered_within(STATEMENT_LIMIT, queueing).await {
            Ok(0) => {}
            Ok(lists) => tracing::warn!(
                "Queue {}: nothing was working {lists} of its lists any more. Each has a job again.",
                binding.raw_queue
            ),
            Err(err) => say_queue_error(binding.parent_queue, &err),
        }
        let trimming = self
            .queue_backend
            .trim_raw_finished(binding.raw_queue, &policy.retention);
        match answered_within(STATEMENT_LIMIT, trimming).await {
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
            places,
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
        let mut told = None;
        let mut kept = KeptSlots::of(queue, at_once);
        while stop.borrow().is_none() {
            while running.try_join_next().is_some() {}
            let takes = jobs_to_take(&jobs);
            say_large_jobs_wait(queue.as_str(), takes, &mut told);
            if running.len() >= at_once || takes == JobsToTake::None {
                tokio::select! {
                    _ = running.join_next() => {}
                    _ = stop.changed() => {}
                }
                continue;
            }
            let of = match kept.next(running.len()) {
                Ok(of) => of,
                Err(wait) => {
                    wait_for_work_or_slot(&wake, wait, &mut running, &mut stop).await;
                    continue;
                }
            };
            let Some(place) = next_place(places.as_ref(), queue, &mut stop).await else {
                break;
            };
            let round = self
                .rounds
                .begin(format!("The worker of queue {}", queue.as_str()));
            match claimed(self.claim_job_of(queue, lease, takes, of)).await {
                Ok(Some(claimed)) => {
                    // If shutdown began while `claim_job` was in flight, immediately
                    // hand the job back instead of starting new work during drain (`#14396`).
                    if stop.borrow().is_some() {
                        drop(place);
                        self.hand_back(queue.as_str(), claimed.id).await;
                        break;
                    }
                    if is_running_still(&jobs, queue, claimed.id) {
                        continue;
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
                    let started =
                        Running::start(&jobs, (claimed.id, taken), queue, &claimed, takes);
                    running.spawn(
                        Arc::clone(&self).run_job(queue, claimed, None, lease, started, place),
                    );
                }
                Ok(None) if kept.none_waited(of) => {}
                Ok(None) if takes == JobsToTake::Small => {
                    drop((place, round));
                    wait_beside_large(&wake, &mut running, &mut stop).await;
                }
                Ok(None) if of != OfProjects::All && !running.is_empty() => {
                    drop(place);
                    let wait = self.time_to_look_again(queue, look_again).await;
                    drop(round);
                    wait_for_work_or_slot(&wake, wait, &mut running, &mut stop).await;
                }
                Ok(None) => {
                    drop(place);
                    let wait = self.time_to_look_again(queue, look_again).await;
                    drop(round);
                    wait_for_work(&wake, wait, &mut stop).await;
                }
                Err(err) => {
                    drop((place, round));
                    say_queue_error(queue, &err);
                    if !matches!(err, WorkerError::GaveUpJob(_)) {
                        wait_for_work(&wake, look_again, &mut stop).await;
                    }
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
        places: Option<Arc<JobPlaces>>,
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
        let mut told = None;
        while stop.borrow().is_none() {
            while running.try_join_next().is_some() {}
            let takes = jobs_to_take(&jobs);
            say_large_jobs_wait(binding.raw_queue, takes, &mut told);
            if running.len() >= at_once || takes == JobsToTake::None {
                tokio::select! {
                    _ = running.join_next() => {}
                    _ = stop.changed() => {}
                }
                continue;
            }
            let Some(place) = next_place(places.as_ref(), queue, &mut stop).await else {
                break;
            };
            let round = self
                .rounds
                .begin(format!("The worker of queue {}", binding.raw_queue));
            let claiming = self.claim_raw_job_of(binding.raw_queue, lease, takes);
            match claimed(claiming).await {
                Ok(Some(claimed)) => {
                    if stop.borrow().is_some() {
                        drop(place);
                        self.hand_back(binding.raw_queue, claimed.id).await;
                        break;
                    }
                    if is_running_still(&jobs, queue, claimed.id) {
                        continue;
                    }
                    counts.jobs_taken.fetch_add(1, Ordering::SeqCst);
                    taken += 1;
                    let started =
                        Running::start(&jobs, (claimed.id, taken), queue, &claimed, takes);
                    running.spawn(Arc::clone(&self).run_job(
                        queue,
                        claimed,
                        Some(binding.default_job_name),
                        lease,
                        started,
                        place,
                    ));
                }
                Ok(None) if takes == JobsToTake::Small => {
                    drop((place, round));
                    wait_beside_large(&wake, &mut running, &mut stop).await;
                }
                Ok(None) => {
                    drop((place, round));
                    wait_for_work(&wake, look_again, &mut stop).await;
                }
                Err(err) => {
                    drop((place, round));
                    say_queue_error(queue, &err);
                    if !matches!(err, WorkerError::GaveUpJob(_)) {
                        wait_for_work(&wake, look_again, &mut stop).await;
                    }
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

    /// How long a queue's worker that found no job waits before looking
    /// again: its `drainDelay`, or less when a queued job falls due sooner.
    async fn time_to_look_again(&self, queue: QueueName, look_again: Duration) -> Duration {
        let asking = answered_within(STATEMENT_LIMIT, self.queue_backend.next_due_at(queue));
        let Ok(Some(due)) = asking.await else {
            return look_again;
        };
        let Some(now) = self.queue_clock.ask(self.queue_backend.as_ref()).await else {
            return look_again;
        };
        (due - now)
            .to_std()
            .unwrap_or(Duration::ZERO)
            .clamp(SHORTEST_LOOK_AGAIN, look_again.max(SHORTEST_LOOK_AGAIN))
    }

    /// Gives back job `job_id`, claimed as the shutdown began.
    async fn hand_back(&self, queue: &str, job_id: i64) {
        let moving =
            self.queue_backend
                .move_to_delayed(job_id, &self.config.worker_id, Duration::ZERO);
        if let Err(err) = answered_within(QUICK_ANSWER_LIMIT, moving).await {
            tracing::warn!(
                queue,
                job_id,
                error = %err,
                "Could not hand back job claimed as shutdown began"
            );
        }
    }

    /// Runs a claimed job in its `place`, renewing its lease beside it until it ends; it is
    /// `started` among its queue's running jobs until then. One of a queue drained for another
    /// runs as `default_job_name` unless it names its job.
    async fn run_job(
        self: Arc<Self>,
        queue: QueueName,
        claimed: ClaimedJob,
        default_job_name: Option<&'static str>,
        lease: Duration,
        started: Running,
        place: Option<JobPlace>,
    ) {
        let job_id = claimed.id;
        let job = self.process_claimed_job_with_deadline(
            queue,
            claimed,
            default_job_name,
            Some(started.lease.clone()),
        );
        let ended: Result<JobProcessOutcome, WorkerError> = tokio::select! {
            ended = in_place(place, job) => ended,
            never = self.keep_lease(queue, job_id, lease, &started.lease) => match never {},
        };
        if let Err(err) = ended {
            say_queue_error(queue, &err);
        }
        drop(started);
    }

    /// Renews job `job_id`'s lease every half of it, beside the job, which goes on meanwhile; a
    /// moment later when that got no answer, so that it does not lapse for one connection that
    /// fell silent. Once the lease is lost it is not renewed any more, and `held` ends.
    async fn keep_lease(
        &self,
        queue: QueueName,
        job_id: i64,
        lease: Duration,
        held: &JobDeadline,
    ) -> Infallible {
        let every = (lease / 2).max(SHORTEST_LOOK_AGAIN);
        let mut wait = every;
        loop {
            tokio::time::sleep(wait).await;
            wait = match self.renew_lock(queue, job_id, lease, held).await {
                Ok(true) => every,
                Ok(false) => std::future::pending().await,
                Err(_) => every.min(RENEWED_AGAIN_AFTER),
            };
        }
    }

    /// Renews the row lease for `job_id`. Answers `false` when the lease was
    /// definitively lost, immediately cancelling `lease_deadline`
    /// so the job is ended and its renewal stops (`#16143`).
    async fn renew_lock(
        &self,
        queue: QueueName,
        job_id: i64,
        lease: Duration,
        lease_deadline: &JobDeadline,
    ) -> Result<bool, WorkerError> {
        let renewing = self
            .queue_backend
            .renew_lease(job_id, &self.config.worker_id, lease);
        let renewed = answered_within(QUICK_ANSWER_LIMIT, renewing).await;
        match &renewed {
            Ok(true) => {}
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
            }
            Err(err) => {
                tracing::error!(
                    "Queue worker error on {}: could not renew lock for job {job_id}: {err}",
                    queue.as_str()
                );
                crate::job_metrics::count_worker_error(queue);
            }
        }
        renewed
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

    /// Records that this process takes jobs from `queues`, for the next `ttl`.
    async fn heartbeat(&self, queues: &[QueueName], ttl: Duration) -> Result<(), WorkerError> {
        let beat = self.process_registry.heartbeat_queue_workers(
            queues,
            &self.config.worker_id,
            &self.config.app_version,
            ttl,
        );
        let beat = async { beat.await.map_err(WorkerError::Queue) };
        answered_within(STATEMENT_LIMIT, beat).await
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
                    if let Ok(Err(err)) = caught(self.heartbeat(&queues, ttl)).await {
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
        if let Some(node) = &self.node_workers {
            let since = self.queue_clock.ask(self.queue_backend.as_ref()).await;
            let have_stopped = tokio::select! {
                have_stopped = node.stopped() => have_stopped,
                _ = stop.changed() => return Vec::new(),
            };
            if let Some(since) = since.filter(|_| have_stopped) {
                self.queue_late_runs(&schedules, since, &counts).await;
            }
            let node = node.clone();
            tokio::spawn(async move { node.forget_schedules().await });
        }
        let mut times_set_back = self.queue_clock.times_set_back();
        loop {
            if stop.borrow().is_some() {
                return Vec::new();
            }
            let round = self.rounds.begin("The scheduler of due jobs".to_string());
            let Some(now) = self.queue_clock.ask(self.queue_backend.as_ref()).await else {
                drop(round);
                tokio::select! {
                    () = tokio::time::sleep(QUEUE_RUN_AGAIN_AFTER) => continue,
                    _ = stop.changed() => return Vec::new(),
                }
            };
            if times_set_back != self.queue_clock.times_set_back() {
                times_set_back = self.queue_clock.times_set_back();
                tracing::warn!("PostgreSQL's clock was set back, so the next run of each scheduled job is queued again, by the time it says now.");
                for schedule in &mut schedules {
                    schedule.due = None;
                }
            }
            // Drain any pending scheduled-run claim notifications first.
            while let Ok(claimed) = claimed_rx.try_recv() {
                self.queue_run_after(&mut schedules, claimed, &counts).await;
            }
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
                let asking = self.queue_backend.pending_due_run_keys(queue, &keys);
                match answered_within(STATEMENT_LIMIT, asking).await {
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
                    self.queue_next_run(schedule, &counts).await;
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
                        self.queue_next_run(schedule, &counts).await;
                    } else {
                        // This schedule's own due run is still queued (or DB check failed):
                        // wake the worker without piling up another copy (`#14409`).
                        wakes[&schedule.queue].notify_one();
                    }
                }
            }
            drop(round);
            let wait = next_wait(&schedules, self.queue_clock.now());
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                Some(claimed) = claimed_rx.recv() => {
                    if stop.borrow().is_some() {
                        return Vec::new();
                    }
                    self.queue_run_after(&mut schedules, claimed, &counts).await;
                }
                _ = stop.changed() => return Vec::new(),
            }
        }
    }

    /// Queues, of each of `schedules` that runs every minute, the run that fell due first after
    /// `since`, while this server left them to Node's workers: those take no more jobs for as
    /// long as they finish the last ones. A schedule with fewer runs may have had its run there: its
    /// next time in their queues says ([`crate::bullmq_cutover`]).
    async fn queue_late_runs(&self, schedules: &[Schedule], since: DateTime<Utc>, counts: &Counts) {
        let Some(now) = self.queue_clock.ask(self.queue_backend.as_ref()).await else {
            return;
        };
        for schedule in schedules {
            let Some(due) = schedule.expr.next_after(since).filter(|due| *due <= now) else {
                continue;
            };
            if schedule
                .expr
                .interval_seconds()
                .is_none_or(|every| every > 60)
            {
                continue;
            }
            match self
                .queue_backend
                .enqueue_late_run(schedule.queue, &schedule.job_name, due)
                .await
            {
                Ok(queued) => {
                    counts
                        .runs_queued
                        .fetch_add(u64::from(queued), Ordering::SeqCst);
                }
                Err(err) => tracing::error!(
                    "Could not queue the run of {} that was due at {due}: {err}",
                    schedule.job_name
                ),
            }
        }
    }

    /// Queues the run after the one a worker here took: of the job `claimed_job`, due at
    /// `claimed_due`.
    async fn queue_run_after(
        &self,
        schedules: &mut [Schedule],
        (claimed_job, claimed_due): (String, Option<DateTime<Utc>>),
        counts: &Counts,
    ) {
        let Some(now) = self.queue_clock.now() else {
            return;
        };
        for schedule in schedules.iter_mut().filter(|s| s.job_name == claimed_job) {
            let matched_due = claimed_due.is_some() && schedule.due == claimed_due;
            schedule.awaiting_claim = false;
            if matched_due || schedule.due.is_none_or(|due| due <= now) {
                self.queue_next_run(schedule, counts).await;
            }
        }
    }

    /// Queues the run of `schedule` due next by the queue's clock (or after the
    /// run it queued last, if that is later), unless one of that time is, or
    /// was, queued.
    async fn queue_next_run(&self, schedule: &mut Schedule, counts: &Counts) {
        let Some(now) = self.queue_clock.now() else {
            return;
        };
        let after = schedule.due.map_or(now, |due| due.max(now));
        schedule.due = None;
        schedule.awaiting_claim = false;
        let Some(due) = schedule.expr.next_after(after) else {
            return;
        };
        let queueing = self
            .queue_backend
            .enqueue_due_run(schedule.queue, &schedule.job_name, due);
        match answered_within(STATEMENT_LIMIT, queueing).await {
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

/// Waits for a place for a job of `queue`, where the jobs' places are counted. `None` once the
/// driver stops.
async fn next_place(
    places: Option<&Arc<JobPlaces>>,
    queue: QueueName,
    stop: &mut Stop,
) -> Option<Option<JobPlace>> {
    let Some(places) = places else {
        return Some(None);
    };
    tokio::select! {
        biased;
        place = places.take(queue.as_str()) => Some(Some(place)),
        _ = stop.changed() => None,
    }
}

/// Runs `job` in its `place`, where it has one.
async fn in_place<F: Future>(place: Option<JobPlace>, job: F) -> F::Output {
    match place {
        Some(place) => place.hold_while(job).await,
        None => job.await,
    }
}

/// How long the scheduler sleeps at the queue's time `now`: until the next run
/// it queued falls due, or a while where a schedule has none queued or is
/// awaiting claim under load.
fn next_wait(schedules: &[Schedule], now: Option<DateTime<Utc>>) -> Duration {
    schedules
        .iter()
        .map(|schedule| match (schedule.due, now) {
            (Some(due), Some(now)) if !schedule.awaiting_claim => {
                (due - now).to_std().unwrap_or(Duration::ZERO)
            }
            _ => QUEUE_RUN_AGAIN_AFTER,
        })
        .min()
        .unwrap_or(QUEUE_RUN_AGAIN_AFTER)
        .min(LOOK_AT_CLOCK_WITHIN)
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

/// Looks every minute whether one of the loops stands still, until the driver stops.
async fn watch_rounds(rounds: Rounds, mut stop: Stop) -> Vec<String> {
    loop {
        tokio::select! {
            () = tokio::time::sleep(ROUNDS_LOOKED_AT_EVERY) => {
                rounds.say_who_stands_still();
            }
            _ = stop.changed() => return Vec::new(),
        }
    }
}

async fn wait_for_work(wake: &Notify, wait: Duration, stop: &mut Stop) {
    tokio::select! {
        () = wake.notified() => {}
        () = tokio::time::sleep(wait) => {}
        _ = stop.changed() => {}
    }
}

/// Like [`wait_for_work`], also waking the instant a running task finishes so a queue with a
/// per-project concurrency cap immediately claims the project's next waiting job.
async fn wait_for_work_or_slot(
    wake: &Notify,
    wait: Duration,
    running: &mut JoinSet<()>,
    stop: &mut Stop,
) {
    tokio::select! {
        _ = running.join_next() => {}
        () = wake.notified() => {}
        () = tokio::time::sleep(wait) => {}
        _ = stop.changed() => {}
    }
}

/// Waits until a small job may be there, or one of those that run has ended: a large one may be
/// taken then.
async fn wait_beside_large(wake: &Notify, running: &mut JoinSet<()>, stop: &mut Stop) {
    tokio::select! {
        _ = running.join_next() => {}
        () = wait_for_work(wake, LOOK_FOR_SMALL_AGAIN, stop) => {}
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
    caught(answered_within(STATEMENT_LIMIT, claiming))
        .await
        .unwrap_or_else(|panicked| Err(WorkerError::Queue(panicked.to_string())))
}

fn say_queue_error(queue: QueueName, err: &WorkerError) {
    tracing::error!("Queue worker error on {}:", queue.as_str());
    tracing::error!("{err}");
    crate::job_metrics::count_worker_error(queue);
}

/// The payload of scheduled job `job_name`'s run due at `due_at`.
pub(crate) fn due_run_payload(job_name: &str, due_at: DateTime<Utc>, is_late: bool) -> Value {
    let mut payload = json!({
        "jobName": job_name,
        "isScheduledRun": true,
        "dueAt": due_at.to_rfc3339(),
        "data": {},
    });
    if is_late {
        payload["isLate"] = json!(true);
    }
    payload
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

    /// A loop that has been at one round for three minutes is told of in the log every minute
    /// from then on, until the round is over (#17633).
    #[tokio::test(start_paused = true)]
    async fn a_loop_that_stands_still_is_told_of_until_it_goes_on() {
        let (log, rounds) = (ou_testkit::CapturedLog::default(), Rounds::default());
        let _listening = log.listen();
        let (_stop, stopped) = watch::channel(None);
        let watching = tokio::spawn(watch_rounds(rounds.clone(), stopped));
        let told = || {
            let lines = log.lines();
            let told = lines.iter().filter(|line| line.contains("stood still"));
            told.cloned().collect::<Vec<_>>()
        };
        let quick = rounds.begin("The worker of queue Worker".to_string());
        let round = rounds.begin("The scheduler of due jobs".to_string());
        tokio::time::sleep(Duration::from_secs(150)).await;
        drop(quick);
        assert_eq!(told(), Vec::<String>::new());

        tokio::time::sleep(Duration::from_secs(120)).await;
        let lines = told();
        assert_eq!(lines.len(), 2, "{lines:?}");
        let first = "ERROR The scheduler of due jobs has stood still for 3 minutes, and jobs wait.";
        assert!(lines[0].starts_with(first), "{lines:?}");

        drop(round);
        tokio::time::sleep(Duration::from_secs(300)).await;
        assert_eq!(told().len(), 2);
        watching.abort();
    }

    #[tokio::test]
    async fn raw_queue_driver_renew_lock_unfinished_drain_and_helpers() {
        let mut env = EnvSource::new();
        env.set("WORKER_QUEUES", "Worker");
        let cfg = WorkerConfig::from_env(&env);
        let rt = Arc::new(WorkerRuntime::in_memory(cfg));
        rt.open_boot_gate();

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
        let renewed = rt
            .renew_lock(
                QueueName::Worker,
                999_999,
                Duration::from_secs(5),
                &lease_dl,
            )
            .await;
        assert!(matches!(renewed, Ok(false)));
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

    #[test]
    fn small_jobs_wait_for_no_large_one_but_may_have_as_much_data_as_those() {
        let jobs = RunningJobs::default();
        let start = |id: i64, data_bytes: usize, taken_of: JobsToTake| {
            let job = RunningJob {
                job_name: "Demo".to_string(),
                started: Instant::now(),
                data_bytes,
                is_beside_large: taken_of == JobsToTake::Small,
                lease: JobDeadline::none(),
            };
            jobs.lock().insert((id, 0), job);
            jobs_to_take(&jobs)
        };
        let end = |id: i64| {
            jobs.lock().remove(&(id, 0));
            jobs_to_take(&jobs)
        };
        let most = LARGE_JOBS_WAIT_FROM;
        assert_eq!(jobs_to_take(&jobs), JobsToTake::Any);
        assert_eq!(start(1, most - 1, JobsToTake::Any), JobsToTake::Any);
        assert_eq!(start(2, 10 * most, JobsToTake::Any), JobsToTake::Small);
        assert_eq!(start(3, most - 1, JobsToTake::Small), JobsToTake::Small);
        assert_eq!(start(4, 1, JobsToTake::Small), JobsToTake::None);
        assert_eq!(end(2), JobsToTake::None);
        assert_eq!(end(3), JobsToTake::Small);
        assert_eq!(end(1), JobsToTake::Any);
    }

    #[tokio::test]
    async fn the_metrics_tell_how_many_jobs_have_and_wait_for_a_place() {
        let places = Arc::new(JobPlaces::new(1, &[]));
        places.observe();
        let read = || {
            (
                QUEUE_JOB_CONNECTIONS_RUNNING.read_now(),
                QUEUE_JOB_CONNECTIONS_WAITING.read_now(),
            )
        };
        let told = |running, waiting| (vec![(running, vec![])], vec![(waiting, vec![])]);
        let (_stop_tx, mut stop) = watch::channel(None);
        assert_eq!(read(), told(0.0, 0.0));

        let first = next_place(Some(&places), QueueName::Worker, &mut stop).await;
        assert!(first.as_ref().is_some_and(Option::is_some));
        assert_eq!(read(), told(1.0, 0.0));

        let mut waiter_stop = stop.clone();
        let waiting = next_place(Some(&places), QueueName::Worker, &mut waiter_stop);
        tokio::pin!(waiting);
        let not_yet = tokio::time::timeout(Duration::from_millis(20), &mut waiting).await;
        assert!(not_yet.is_err());
        assert_eq!(read(), told(1.0, 1.0));

        drop(first);
        let second = waiting.await;
        assert!(second.as_ref().is_some_and(Option::is_some));
        assert_eq!(read(), told(1.0, 0.0));
        drop(second);
        assert_eq!(read(), told(0.0, 0.0));
        // Where they are not counted a job runs without one.
        let uncounted = next_place(None, QueueName::Worker, &mut stop).await;
        assert!(uncounted.is_some_and(|place| place.is_none()));
    }
}
