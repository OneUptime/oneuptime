//! The jobs OneUptime queues and runs in the background, as AppMetrics.ts defines them.
//! `messaging.destination.name` is the queue and `messaging.operation.name` the job;
//! `messaging.system` is `bullmq`, Node's name for its job queue.

use std::collections::BTreeMap;
use std::sync::{Once, OnceLock};

use parking_lot::Mutex;

use super::{
    attributes_of, counter, gauge, histogram, up_down_counter, Attributes, Metric,
    WORKER_JOB_DURATION_BUCKETS_IN_MS,
};

/// `messaging.system`, as Node named its job queue.
pub const SYSTEM: &str = "bullmq";

const JOB: &[&str] = &[
    "messaging.system",
    "messaging.destination.name",
    "messaging.operation.name",
];
const RUN: &[&str] = &[
    "messaging.system",
    "messaging.destination.name",
    "messaging.operation.name",
    "outcome",
];
const QUEUE: &[&str] = &["messaging.system", "messaging.destination.name"];

pub static JOB_COUNT: Metric = counter(
    "worker.job.count",
    "1",
    RUN,
    "Number of background worker jobs processed, partitioned by queue, job name and outcome.",
);
pub static JOB_DURATION: Metric = histogram(
    "worker.job.duration",
    "ms",
    RUN,
    WORKER_JOB_DURATION_BUCKETS_IN_MS,
    "Duration of background worker job execution.",
);
pub static JOB_ACTIVE: Metric = up_down_counter(
    "worker.job.active",
    "1",
    JOB,
    "Number of worker jobs currently executing.",
);
pub static JOB_WAIT_DURATION: Metric = histogram(
    "worker.job.wait.duration",
    "ms",
    JOB,
    WORKER_JOB_DURATION_BUCKETS_IN_MS,
    "Queue wait time from a BullMQ job becoming eligible until a worker starts executing it.",
);
pub static JOB_RETRY_COUNT: Metric = counter(
    "worker.job.retry.count",
    "1",
    JOB,
    "Number of BullMQ job retries started (attemptsMade > 0), partitioned by queue and job name.",
);
pub static JOB_STALLED_COUNT: Metric = counter(
    "worker.job.stalled.count",
    "1",
    QUEUE,
    "Number of BullMQ jobs detected as stalled (lock expired before completion), partitioned by queue.",
);
pub static ERROR_COUNT: Metric = counter(
    "worker.error.count",
    "1",
    QUEUE,
    "Number of BullMQ worker-level errors (connection or fetch-loop failures), partitioned by queue.",
);
pub static ENQUEUE_COUNT: Metric = counter(
    "queue.enqueue.count",
    "1",
    &["messaging.system", "messaging.destination.name", "outcome"],
    "Number of jobs added to BullMQ queues, partitioned by destination queue and outcome.",
);
pub static QUEUE_SIZE: Metric = gauge(
    "queue.size",
    "1",
    &["messaging.system", "messaging.destination.name", "state"],
    "Number of BullMQ jobs in each queue, partitioned by job state.",
);

/// Every background-job metric the Monitor OneUptime page lists, in its order.
pub static ALL: [&Metric; 9] = [
    &JOB_COUNT,
    &JOB_DURATION,
    &JOB_ACTIVE,
    &JOB_WAIT_DURATION,
    &JOB_RETRY_COUNT,
    &JOB_STALLED_COUNT,
    &ERROR_COUNT,
    &ENQUEUE_COUNT,
    &QUEUE_SIZE,
];

/// Those this release does not record: none.
pub static NOT_RECORDED: [&Metric; 0] = [];

/// How adding a job to a queue went (`outcome` of `queue.enqueue.count`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enqueued {
    /// The job was added.
    Enqueued,
    /// A job of the same key was already waiting or running: none was added.
    Deduplicated,
    /// It could not be added.
    Error,
}

impl Enqueued {
    /// The outcome's name, as the metrics say it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Enqueued => "enqueued",
            Self::Deduplicated => "deduplicated",
            Self::Error => "error",
        }
    }

    /// How an insert that skips a job whose key is already active went: one row inserted
    /// is a job added, none one deduplicated, and a failed insert an error.
    pub fn of_insert<E>(inserted: &Result<u64, E>) -> Self {
        match inserted {
            Ok(0) => Self::Deduplicated,
            Ok(_) => Self::Enqueued,
            Err(_) => Self::Error,
        }
    }
}

/// Counts a job added to `queue`, by how that went (`recordQueueEnqueueMetric` in Node's
/// Queue.ts). A scheduled job's next run is not counted: Node's queue added those itself.
pub fn count_enqueue(queue: &str, outcome: Enqueued) {
    ENQUEUE_COUNT.add(
        1.0,
        &[
            ("messaging.system", SYSTEM),
            ("messaging.destination.name", queue),
            ("outcome", outcome.as_str()),
        ],
    );
}

/// How many jobs a queue holds now, by the `state` of `queue.size`, as Node's
/// `readQueueStats` counted a BullMQ queue's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueueSizes {
    /// Ready to run, waiting for a worker (`waiting`, BullMQ's prioritized jobs among them).
    pub waiting: u64,
    /// Running now (`active`).
    pub active: u64,
    /// Waiting for their time, such as a retry after its backoff (`delayed`).
    pub delayed: u64,
    /// A scheduled job's next run, queued ahead of its time (`scheduled`).
    pub scheduled: u64,
    /// Failed for good, kept as long as the queue keeps a failed job (`failed`).
    pub failed: u64,
}

impl QueueSizes {
    /// Each state's count, by its name in `queue.size`, in Node's order.
    pub fn by_state(&self) -> [(&'static str, u64); 5] {
        [
            ("waiting", self.waiting),
            ("active", self.active),
            ("delayed", self.delayed),
            ("scheduled", self.scheduled),
            ("failed", self.failed),
        ]
    }

    /// Adds `other`'s counts to these.
    pub fn add(&mut self, other: &QueueSizes) {
        self.waiting += other.waiting;
        self.active += other.active;
        self.delayed += other.delayed;
        self.scheduled += other.scheduled;
        self.failed += other.failed;
    }
}

/// Each queue's sizes as read last, by the queue's name.
fn queue_sizes() -> &'static Mutex<BTreeMap<String, QueueSizes>> {
    static SIZES: OnceLock<Mutex<BTreeMap<String, QueueSizes>>> = OnceLock::new();
    SIZES.get_or_init(Mutex::default)
}

/// Keeps `sizes`, by queue, as what `queue.size` reports until the next reading. A queue
/// left out is reported as nothing, as Node observed nothing of a queue it could not read.
pub fn set_queue_sizes(sizes: BTreeMap<String, QueueSizes>) {
    static OBSERVED: Once = Once::new();
    OBSERVED.call_once(|| QUEUE_SIZE.observe(observed_queue_sizes));
    *queue_sizes().lock() = sizes;
}

/// What `queue.size` reads: each queue's count in each state.
fn observed_queue_sizes() -> Vec<(f64, Attributes)> {
    queue_sizes()
        .lock()
        .iter()
        .flat_map(|(queue, sizes)| {
            sizes.by_state().map(|(state, count)| {
                let attributes = attributes_of(&[
                    ("messaging.system", SYSTEM),
                    ("messaging.destination.name", queue.as_str()),
                    ("state", state),
                ]);
                (count as f64, attributes)
            })
        })
        .collect()
}

/// How a job's run ended (`outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It ran to its end.
    Success,
    /// It failed.
    Failure,
    /// It failed for its time limit.
    Timeout,
    /// It went back to its queue, to run later.
    Delayed,
}

impl Outcome {
    /// The outcome's name, as the metrics say it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Timeout => "timeout",
            Self::Delayed => "delayed",
        }
    }
}

/// Whether `text` is a UUID, in either case.
fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// A job's name as the metrics say it (`getMetricJobName` in QueueWorker.ts), so the names
/// stay a few: a job named by a workflow run's id is `ExecuteWorkflow` on the `Workflow`
/// queue, and one that resumes a run `ResumeWorkflow`; on another queue, `dynamic`.
pub fn job_name(queue: &str, raw: &str) -> String {
    let name = if raw.is_empty() { "unknown" } else { raw };
    let split = name
        .len()
        .checked_sub("-resume".len())
        .and_then(|at| Some((name.get(..at)?, name.get(at..)?)));
    let (id, resumes) = match split {
        Some((id, suffix)) if suffix.eq_ignore_ascii_case("-resume") && is_uuid(id) => (id, true),
        _ => (name, false),
    };
    if !is_uuid(id) {
        return name.to_string();
    }
    match (queue == "Workflow", resumes) {
        (true, true) => "ResumeWorkflow".to_string(),
        (true, false) => "ExecuteWorkflow".to_string(),
        (false, _) => "dynamic".to_string(),
    }
}
