//! The jobs OneUptime runs on a schedule, as AppMetrics.ts defines them. `cron.job` is the
//! job's name, and `cron.runner` what started the run, by Node's names: `bullmq` for a run the
//! workers take from the job queue, `node_cron` for one a server starts on its own timer.

use std::time::Duration;

use super::{counter, histogram, Metric, WORKER_JOB_DURATION_BUCKETS_IN_MS};

const RUN: &[&str] = &["cron.job", "cron.runner", "outcome"];

pub static RUN_COUNT: Metric = counter(
    "oneuptime.cron.run.count",
    "1",
    RUN,
    "Number of scheduled cron job runs, partitioned by job name, runner (bullmq or node_cron), and outcome.",
);
pub static RUN_DURATION: Metric = histogram(
    "oneuptime.cron.run.duration",
    "ms",
    RUN,
    WORKER_JOB_DURATION_BUCKETS_IN_MS,
    "Duration of scheduled cron job executions.",
);
pub static SKIPPED_COUNT: Metric = counter(
    "oneuptime.cron.skipped.count",
    "1",
    &["cron.job", "reason"],
    "Number of scheduled cron job ticks skipped (for example because a previous run still held the CronLock).",
);

/// Every scheduled-job metric the Monitor OneUptime page lists, in its order.
#[cfg(test)]
pub static ALL: [&Metric; 3] = [&RUN_COUNT, &RUN_DURATION, &SKIPPED_COUNT];

/// The `reason` of a run skipped because the previous run still held the job's lock.
pub const HELD_BY_ANOTHER_RUN: &str = "held_by_another_run";

/// What started a run (`cron.runner`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runner {
    /// The workers took it from the job queue, where its schedule put it (`bullmq`).
    Queue,
    /// A server started it on its own timer, as Node's `BasicCron` did (`node_cron`).
    Timer,
}

impl Runner {
    /// The runner's name, as the metrics say it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queue => "bullmq",
            Self::Timer => "node_cron",
        }
    }
}

/// How a run ended (`outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It ran to its end.
    Success,
    /// It failed, or was stopped at its time limit.
    Error,
    /// It did not run: the previous run still held the job's lock.
    Skipped,
}

impl Outcome {
    /// The outcome's name, as the metrics say it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
            Self::Skipped => "skipped",
        }
    }
}

/// Records one run of `job`: counted by how it ended, and how long it took unless it was
/// skipped (`recordCronMetrics` in Cron.ts, `runInstrumentedCronTick` in BasicCron.ts).
pub fn record_run(job: &str, runner: Runner, outcome: Outcome, took: Duration) {
    let attributes = [
        ("cron.job", job),
        ("cron.runner", runner.as_str()),
        ("outcome", outcome.as_str()),
    ];
    RUN_COUNT.add(1.0, &attributes);
    if outcome != Outcome::Skipped {
        RUN_DURATION.record(took.as_secs_f64() * 1000.0, &attributes);
    }
    // Scheduled jobs taken from the BullMQ queue are already counted once by `CountedJob`.
    if runner == Runner::Timer && outcome == Outcome::Error {
        super::health::record_fault(super::health::FaultClass::CodeFault, "CronJobError");
    }
}

/// Records a run of `job` the workers skipped because the previous run still held the
/// job's lock: a skip for that reason, and a skipped run.
pub fn record_skipped_for_held_lock(job: &str) {
    SKIPPED_COUNT.add(1.0, &[("cron.job", job), ("reason", HELD_BY_ANOTHER_RUN)]);
    record_run(job, Runner::Queue, Outcome::Skipped, Duration::ZERO);
}
