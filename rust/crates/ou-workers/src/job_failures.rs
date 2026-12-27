//! What a failed job keeps for the failed-job view (Admin Dashboard ›
//! Health › Background queues), as Node's queue worker kept it in BullMQ
//! (`QueueWorker.ts`, `QueueJobContext.ts`):
//!
//! - **Its log** ([`JobLog`]): the lines Node's queue worker wrote to a
//!   job's log as it ran it, in its words: `Started "<job>" (timeout: 5m,
//!   waited 2s in queue).`, and how it ended - `Failed with error: <message>`,
//!   or `Time limit of 5m reached — ...` and `Job Timeout: ...` - each after
//!   the time since the attempt started (`[+1s]`), at most 50 an attempt and
//!   400 characters a line. Rust's jobs themselves write no lines of their
//!   own: they have no `QueueJobContext.log` / `setPhase`, and say what
//!   they did through their run report and the server's log.
//! - **Its stack trace** ([`attempt_stack`]): where BullMQ kept each failed
//!   attempt's JavaScript stack trace, the attempt's error with the errors
//!   that caused it ([`HandlerError::causes`]), as `Caused by:` lines.
//! - **Its options** ([`job_options`]): BullMQ's job options, as this
//!   server ran it - its attempts and the backoff between them, its
//!   priority, its first delay, its deduplication key or a scheduled run's
//!   id, its schedule, its time limit, and what its queue keeps of finished
//!   jobs.
//!
//! The texts are kept without the secrets Node's log redaction takes out
//! (`ou_log_redaction`), as the run history keeps a run's error.

use crate::cron::HandlerError;
use crate::queues::QueueName;
use chrono::{DateTime, Utc};
use ou_jobs::{ClaimedJob, JobFailure};
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

/// How many lines one attempt writes to its job's log
/// (`MAX_REDIS_LOG_LINES`).
pub const MAX_LOG_LINES_PER_ATTEMPT: usize = 50;

/// How many characters of a line are kept (`MAX_LOG_LINE_LENGTH`).
pub const MAX_LOG_LINE_LENGTH: usize = 400;

/// What separates an error from each error that caused it.
pub const CAUSED_BY: &str = "Caused by: ";

/// A duration as Node's `QueueJobContext.formatDuration` writes it:
/// `850ms`, `12s`, `3m`, `3m 5s`, `2h`, `2h 10m`.
pub fn format_duration(duration: Duration) -> String {
    let ms = duration.as_millis();
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let seconds = (ms + 500) / 1000;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let (minutes, seconds) = (seconds / 60, seconds % 60);
    if minutes < 60 {
        return if seconds == 0 {
            format!("{minutes}m")
        } else {
            format!("{minutes}m {seconds}s")
        };
    }
    let (hours, minutes) = (minutes / 60, minutes % 60);
    if minutes == 0 {
        format!("{hours}h")
    } else {
        format!("{hours}h {minutes}m")
    }
}

/// `text` on one line, cut at [`MAX_LOG_LINE_LENGTH`] characters
/// (`QueueJobContext.sanitizeLine`).
fn one_line(text: &str) -> String {
    let collapsed = text
        .split(['\r', '\n'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let collapsed = collapsed.trim();
    if collapsed.chars().count() <= MAX_LOG_LINE_LENGTH {
        return collapsed.to_string();
    }
    let kept: String = collapsed.chars().take(MAX_LOG_LINE_LENGTH).collect();
    format!("{kept}...")
}

/// The log one attempt at a job writes (Node's `QueueJobContext`): each line
/// after the time since the attempt started.
#[derive(Debug, Clone)]
pub struct JobLog {
    started: Instant,
    lines: Vec<String>,
    is_truncation_noted: bool,
}

impl JobLog {
    /// The log of an attempt that starts now.
    pub fn started_now() -> Self {
        Self::started_at(Instant::now())
    }

    /// The log of an attempt that started at `started`.
    pub fn started_at(started: Instant) -> Self {
        Self {
            started,
            lines: Vec::new(),
            is_truncation_noted: false,
        }
    }

    /// How long ago the attempt started.
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Writes `message`, now.
    pub fn write(&mut self, message: &str) {
        self.write_at(self.elapsed(), message);
    }

    /// Writes `message` as of `elapsed` into the attempt: past
    /// [`MAX_LOG_LINES_PER_ATTEMPT`] lines, once, that more were left out.
    pub fn write_at(&mut self, elapsed: Duration, message: &str) {
        let message = one_line(message);
        if message.is_empty() {
            return;
        }
        let at = format_duration(elapsed);
        if self.lines.len() < MAX_LOG_LINES_PER_ATTEMPT {
            self.lines
                .push(ou_log_redaction::redact_log_string(&format!(
                    "[+{at}] {message}"
                )));
        } else if !self.is_truncation_noted {
            self.is_truncation_noted = true;
            self.lines.push(format!(
                "[+{at}] Additional log lines omitted (limit of {MAX_LOG_LINES_PER_ATTEMPT} reached)."
            ));
        }
    }

    /// The lines written, in order.
    pub fn into_lines(self) -> Vec<String> {
        self.lines
    }
}

/// How long a job waited in its queue before this attempt started: from
/// when it fell due until it was claimed, where the queue says both.
pub fn waited_in_queue(job: &ClaimedJob) -> Option<Duration> {
    let waited = job.processed_at? - job.available_at?;
    Some(waited.to_std().unwrap_or(Duration::ZERO))
}

/// `, waited 2s in queue` for a wait of a second or more, as Node notes it.
fn wait_note(waited: Option<Duration>) -> String {
    match waited {
        Some(waited) if waited >= Duration::from_secs(1) => {
            format!(", waited {} in queue", format_duration(waited))
        }
        _ => String::new(),
    }
}

/// The line an attempt starts with (`runJobWithTimeout`).
pub fn started_line(job_name: &str, time_limit: Duration, waited: Option<Duration>) -> String {
    format!(
        "Started \"{job_name}\" (timeout: {}{}).",
        format_duration(time_limit),
        wait_note(waited)
    )
}

/// Writes how an attempt that failed with `error` ended, as Node's queue
/// worker did: that its time limit was reached, at the time it was, once it
/// was; that the job was failed for running past it and its grace, if it
/// was; and otherwise the error it failed with, but for a timeout of its own
/// (a `TimeoutException`, which Node did not write).
pub fn write_ending(
    log: &mut JobLog,
    job_name: &str,
    time_limit: Duration,
    grace: Duration,
    waited: Option<Duration>,
    error: &HandlerError,
) {
    let elapsed = log.elapsed();
    if elapsed >= time_limit {
        log.write_at(
            time_limit,
            &format!(
                "Time limit of {} reached — waiting up to {} grace for in-flight work to finish.",
                format_duration(time_limit),
                format_duration(grace)
            ),
        );
    }
    if elapsed >= time_limit.saturating_add(grace) {
        let waited = wait_note(waited).replacen(", ", "", 1);
        let details = if waited.is_empty() {
            format!("ran {}", format_duration(elapsed))
        } else {
            format!("ran {}, {waited}", format_duration(elapsed))
        };
        log.write_at(
            elapsed,
            &format!(
                "Job Timeout: \"{job_name}\" exceeded its {} limit ({details}).",
                format_duration(time_limit)
            ),
        );
    } else if !matches!(error, HandlerError::Timeout(_)) {
        log.write_at(elapsed, &format!("Failed with error: {}", error.message()));
    }
}

/// What attempt `attempt` failed with, for the job's stack trace: what it
/// `said`, then each error that caused it on a line of its own.
pub fn attempt_stack(attempt: i32, said: &str, causes: &[String]) -> String {
    let mut stack = format!("Attempt {attempt}: {said}");
    for cause in causes {
        stack.push('\n');
        stack.push_str(CAUSED_BY);
        stack.push_str(cause);
    }
    ou_log_redaction::redact_log_string(&stack)
}

/// An attempt the worker ran: its log, from the line it started with, and
/// what the job's options are read from once it fails.
#[derive(Debug, Clone)]
pub struct AttemptRun {
    /// The attempt's log.
    pub log: JobLog,
    /// The job's time limit.
    pub time_limit: Duration,
    /// How long the job waited in its queue before the attempt.
    pub waited: Option<Duration>,
    /// The job's [`first_delay`].
    pub first_delay: Option<Duration>,
    /// The schedule of a scheduled run.
    pub schedule: Option<String>,
}

impl AttemptRun {
    /// An attempt at `job` (its name `job_name`) that starts now, with its
    /// [`started_line`] written.
    pub fn start(
        job: &ClaimedJob,
        job_name: &str,
        time_limit: Duration,
        schedule: Option<String>,
    ) -> Self {
        let waited = waited_in_queue(job);
        let mut log = JobLog::started_now();
        log.write(&started_line(job_name, time_limit, waited));
        Self {
            log,
            time_limit,
            waited,
            first_delay: first_delay(job),
            schedule,
        }
    }
}

/// What `run`, an attempt at `job` on `queue` that failed with `error`,
/// leaves on its job: its error (`reason`), its [`attempt_stack`], its log
/// with how it ended ([`write_ending`], `grace` past its time limit), and the
/// [`job_options`] it ran with, `backoff` between its attempts.
pub fn failed_attempt(
    queue: QueueName,
    job: &ClaimedJob,
    job_name: &str,
    error: &HandlerError,
    backoff: (Duration, Duration),
    grace: Duration,
    run: AttemptRun,
) -> JobFailure {
    let AttemptRun {
        mut log,
        time_limit,
        waited,
        first_delay,
        schedule,
    } = run;
    write_ending(&mut log, job_name, time_limit, grace, waited, error);
    JobFailure {
        reason: ou_log_redaction::redact_log_string(&error.to_string()),
        stack: Some(attempt_stack(
            job.attempts,
            &error.to_string(),
            error.causes(),
        )),
        logs: log.into_lines(),
        options: Some(job_options(
            queue,
            job,
            first_delay,
            backoff,
            Some(time_limit),
            schedule.as_deref(),
        )),
    }
}

/// What a job no worker ran leaves on it when it fails with `reason`: no
/// log, and the options it was queued with.
pub fn unrun_failure(
    queue: QueueName,
    job: &ClaimedJob,
    reason: &str,
    backoff: (Duration, Duration),
) -> JobFailure {
    JobFailure {
        reason: ou_log_redaction::redact_log_string(reason),
        stack: Some(attempt_stack(job.attempts, reason, &[])),
        logs: Vec::new(),
        options: Some(job_options(
            queue,
            job,
            first_delay(job),
            backoff,
            None,
            None,
        )),
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// BullMQ's `KeepJobs`: how many finished jobs are kept, and for how long.
fn keep_jobs(count: u64, age_secs: Option<u64>) -> Value {
    match age_secs {
        Some(age) => json!({ "count": count, "age": age }),
        None => json!({ "count": count }),
    }
}

/// How long after it was queued a job fell due first: its `dueAt` (the
/// time a job queued by name, or a scheduled run, was queued for).
pub fn first_delay(job: &ClaimedJob) -> Option<Duration> {
    let due_at = job.payload.get("dueAt")?.as_str()?;
    let due_at = DateTime::parse_from_rfc3339(due_at)
        .ok()?
        .with_timezone(&Utc);
    (due_at - job.created_at?).to_std().ok()
}

/// The options `job` ran with on `queue`, in BullMQ's names (`JobsOptions`):
/// `attempts`, and with more than one the `backoff` between them
/// (`maxDelay` where this server caps it); `priority` when it has one;
/// `delay`, how long after it was queued it fell due first; `jobId`, a
/// scheduled run's id, or `deduplication`, the key that keeps a second
/// active copy of it out; `repeat`, the schedule of a scheduled run;
/// `timeout`, its time limit, where it ran; and its queue's
/// `removeOnComplete` and `removeOnFail`. `first_delay` is the job's
/// [`first_delay`], read before its payload was handed on.
pub fn job_options(
    queue: QueueName,
    job: &ClaimedJob,
    first_delay: Option<Duration>,
    backoff: (Duration, Duration),
    time_limit: Option<Duration>,
    schedule: Option<&str>,
) -> Value {
    let retention = queue.policy().retention;
    let mut options = Map::new();
    options.insert("attempts".to_string(), json!(job.max_attempts));
    if job.max_attempts > 1 {
        let (delay, max_delay) = backoff;
        let mut backoff = json!({ "type": "exponential", "delay": millis(delay) });
        if max_delay != Duration::MAX {
            backoff["maxDelay"] = json!(millis(max_delay));
        }
        options.insert("backoff".to_string(), backoff);
    }
    if job.priority != 0 {
        options.insert("priority".to_string(), json!(job.priority));
    }
    if let Some(delay) = first_delay.filter(|delay| !delay.is_zero()) {
        options.insert("delay".to_string(), json!(millis(delay)));
    }
    match job.idempotency_key.as_deref() {
        Some(key) if key.starts_with("repeat:") => {
            options.insert("jobId".to_string(), json!(key));
        }
        Some(key) => {
            options.insert("deduplication".to_string(), json!({ "id": key }));
        }
        None => {}
    }
    if let Some(pattern) = schedule {
        options.insert("repeat".to_string(), json!({ "pattern": pattern }));
    }
    if let Some(time_limit) = time_limit {
        options.insert("timeout".to_string(), json!(millis(time_limit)));
    }
    options.insert(
        "removeOnComplete".to_string(),
        keep_jobs(
            retention.keep_completed_count,
            retention.keep_completed_age_secs,
        ),
    );
    options.insert(
        "removeOnFail".to_string(),
        keep_jobs(retention.keep_failed_count, retention.keep_failed_age_secs),
    );
    ou_log_redaction::redact_log_value(&Value::Object(options))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    #[test]
    fn durations_read_as_node_writes_them() {
        for (ms, words) in [
            (0, "0ms"),
            (999, "999ms"),
            (1000, "1s"),
            (1499, "1s"),
            (1500, "2s"),
            (59_499, "59s"),
            (59_500, "1m"),
            (65_000, "1m 5s"),
            (3_599_000, "59m 59s"),
            (3_600_000, "1h"),
            (7_800_000, "2h 10m"),
        ] {
            assert_eq!(format_duration(Duration::from_millis(ms)), words, "{ms}");
        }
    }

    #[test]
    fn a_log_keeps_one_line_a_message_and_at_most_fifty_an_attempt() {
        let mut log = JobLog::started_at(Instant::now());
        log.write_at(Duration::from_millis(5), "first\r\n  second ");
        log.write_at(Duration::from_secs(2), "\n\n");
        log.write_at(Duration::from_secs(3), &"a".repeat(MAX_LOG_LINE_LENGTH + 1));
        log.write_at(
            Duration::ZERO,
            "Authorization: Bearer abcdefghijklmnop0123456789",
        );
        for line in 0..60 {
            log.write_at(Duration::from_secs(61), &format!("line {line}"));
        }
        log.write("never written");
        let lines = log.into_lines();
        assert_eq!(lines.len(), MAX_LOG_LINES_PER_ATTEMPT + 1);
        // Line breaks become spaces, as Node's `[\r\n]+` does; the rest stays.
        assert_eq!(lines[0], "[+5ms] first   second");
        assert_eq!(
            lines[1],
            format!("[+3s] {}...", "a".repeat(MAX_LOG_LINE_LENGTH))
        );
        assert!(lines[2].starts_with("[+0ms] Authorization: "));
        assert!(
            !lines[2].contains("abcdefghijklmnop0123456789"),
            "{}",
            lines[2]
        );
        assert_eq!(lines[3], "[+1m 1s] line 0");
        assert_eq!(
            lines[MAX_LOG_LINES_PER_ATTEMPT],
            "[+1m 1s] Additional log lines omitted (limit of 50 reached)."
        );
    }

    fn claimed(payload: Value) -> ClaimedJob {
        let now = Utc::now();
        ClaimedJob {
            id: 7,
            queue: "Worker".to_string(),
            payload,
            attempts: 2,
            max_attempts: 3,
            lease_expires_at: now,
            priority: 0,
            idempotency_key: None,
            created_at: Some(now - ChronoDuration::seconds(90)),
            available_at: Some(now - ChronoDuration::seconds(3)),
            processed_at: Some(now),
        }
    }

    #[test]
    fn an_attempt_says_how_it_started_and_how_it_ended() {
        let job = claimed(json!({}));
        let waited = waited_in_queue(&job);
        assert_eq!(waited, Some(Duration::from_secs(3)));
        assert_eq!(
            started_line("Monitor:Check", Duration::from_secs(300), waited),
            "Started \"Monitor:Check\" (timeout: 5m, waited 3s in queue)."
        );
        assert_eq!(
            started_line(
                "Monitor:Check",
                Duration::from_secs(300),
                Some(Duration::from_millis(400))
            ),
            "Started \"Monitor:Check\" (timeout: 5m)."
        );
        let early = ClaimedJob {
            available_at: job.processed_at.map(|at| at + ChronoDuration::seconds(1)),
            ..job.clone()
        };
        assert_eq!(waited_in_queue(&early), Some(Duration::ZERO));
        assert_eq!(
            waited_in_queue(&ClaimedJob {
                available_at: None,
                ..job.clone()
            }),
            None
        );

        let failed = HandlerError::Failed("the database refused".to_string());
        let mut log = JobLog::started_at(Instant::now());
        write_ending(
            &mut log,
            "Monitor:Check",
            Duration::from_secs(300),
            Duration::from_secs(30),
            waited,
            &failed,
        );
        let lines = log.into_lines();
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].ends_with("] Failed with error: the database refused"),
            "{lines:?}"
        );

        // A timeout of its own, within the time limit: Node wrote nothing.
        let mut log = JobLog::started_at(Instant::now());
        write_ending(
            &mut log,
            "Monitor:Check",
            Duration::from_secs(300),
            Duration::from_secs(30),
            waited,
            &HandlerError::Timeout("the HTTP call timed out".to_string()),
        );
        assert!(log.into_lines().is_empty());

        // Past the time limit and its grace: both of the worker's lines.
        let Some(started) = Instant::now().checked_sub(Duration::from_millis(1500)) else {
            return;
        };
        let mut log = JobLog::started_at(started);
        write_ending(
            &mut log,
            "Monitor:Check",
            Duration::from_secs(1),
            Duration::from_millis(100),
            waited,
            &HandlerError::Timeout("Monitor:Check timed out".to_string()),
        );
        let lines = log.into_lines();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(
            lines[0],
            "[+1s] Time limit of 1s reached — waiting up to 100ms grace for in-flight work to finish."
        );
        assert!(
            lines[1].contains("Job Timeout: \"Monitor:Check\" exceeded its 1s limit (ran ")
                && lines[1].ends_with(", waited 3s in queue)."),
            "{lines:?}"
        );

        // Past the time limit, failed within the grace: the limit, then the error.
        let mut log = JobLog::started_at(started);
        write_ending(
            &mut log,
            "Monitor:Check",
            Duration::from_secs(1),
            Duration::from_secs(30),
            None,
            &failed,
        );
        let lines = log.into_lines();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("[+1s] Time limit of 1s reached"));
        assert!(lines[1].ends_with("Failed with error: the database refused"));

        // Cut off without a wait to note.
        let mut log = JobLog::started_at(started);
        write_ending(
            &mut log,
            "Monitor:Check",
            Duration::from_millis(100),
            Duration::from_millis(100),
            None,
            &failed,
        );
        let lines = log.into_lines();
        assert!(
            lines[1].starts_with("[+")
                && lines[1].contains("exceeded its 100ms limit (ran ")
                && !lines[1].contains("waited"),
            "{lines:?}"
        );
    }

    #[derive(Debug)]
    struct Refused;

    impl std::fmt::Display for Refused {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("connection refused (password=hunter2)")
        }
    }

    impl std::error::Error for Refused {}

    #[derive(Debug)]
    struct Unsent(Refused);

    impl std::fmt::Display for Unsent {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("error sending request")
        }
    }

    impl std::error::Error for Unsent {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    /// An error that already says its cause.
    #[derive(Debug)]
    struct Says(Refused);

    impl std::fmt::Display for Says {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "could not send: {}", self.0)
        }
    }

    impl std::error::Error for Says {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    /// An error caused by a chain of `depth` more.
    #[derive(Debug)]
    struct Deep {
        depth: u32,
        next: Option<Box<Deep>>,
    }

    impl Deep {
        fn of(depth: u32) -> Self {
            Self {
                depth,
                next: (depth > 0).then(|| Box::new(Self::of(depth - 1))),
            }
        }
    }

    impl std::fmt::Display for Deep {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "level {}", self.depth)
        }
    }

    impl std::error::Error for Deep {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.next
                .as_deref()
                .map(|next| next as &(dyn std::error::Error + 'static))
        }
    }

    #[test]
    fn an_error_keeps_the_causes_it_does_not_already_say() {
        let says = HandlerError::caused_by(&Says(Refused));
        assert_eq!(
            says,
            HandlerError::Failed(
                "could not send: connection refused (password=hunter2)".to_string()
            )
        );
        assert!(says.causes().is_empty());
        let because = HandlerError::failed_because("the webhook failed", &Unsent(Refused));
        assert_eq!(because.to_string(), "job failed: the webhook failed");
        assert_eq!(because.message(), "the webhook failed");
        assert_eq!(
            because.causes(),
            [
                "error sending request".to_string(),
                "connection refused (password=hunter2)".to_string()
            ]
        );
        let deep = HandlerError::caused_by(&Deep::of(40));
        assert_eq!(deep.causes().len(), 16);
        assert_eq!(deep.causes()[0], "level 39");
        let timed_out = HandlerError::Timeout("ran out".to_string());
        assert_eq!(timed_out.message(), "ran out");
        assert!(timed_out.causes().is_empty());
        assert_eq!(HandlerError::Failed("boom".to_string()).message(), "boom");
    }

    #[test]
    fn an_attempt_keeps_its_error_and_its_causes_without_secrets() {
        let caused = HandlerError::caused_by(&Unsent(Refused));
        assert_eq!(caused.message(), "error sending request");
        assert_eq!(
            caused.causes(),
            ["connection refused (password=hunter2)".to_string()]
        );
        let stack = attempt_stack(2, &caused.to_string(), caused.causes());
        assert!(stack.starts_with(
            "Attempt 2: job failed: error sending request\nCaused by: connection refused"
        ));
        assert!(!stack.contains("hunter2"), "{stack}");
        let timed_out = HandlerError::Timeout("ran out".to_string());
        assert_eq!(
            attempt_stack(1, &timed_out.to_string(), timed_out.causes()),
            "Attempt 1: job timed out: ran out"
        );
    }

    #[test]
    fn a_failed_attempt_leaves_its_error_its_log_and_its_options() {
        let job = claimed(json!({}));
        let run = AttemptRun::start(
            &job,
            "Monitor:Check",
            Duration::from_secs(300),
            Some("* * * * *".to_string()),
        );
        assert_eq!(run.waited, Some(Duration::from_secs(3)));
        let error = HandlerError::caused_by(&Unsent(Refused));
        let failure = failed_attempt(
            QueueName::Worker,
            &job,
            "Monitor:Check",
            &error,
            (Duration::from_secs(5), Duration::from_secs(60)),
            Duration::from_secs(30),
            run,
        );
        assert_eq!(failure.reason, "job failed: error sending request");
        let stack = failure.stack.unwrap_or_default();
        assert!(
            stack.starts_with(
                "Attempt 2: job failed: error sending request\nCaused by: connection refused"
            ),
            "{stack}"
        );
        assert!(!stack.contains("hunter2"));
        assert_eq!(failure.logs.len(), 2, "{:?}", failure.logs);
        assert!(failure.logs[0]
            .ends_with("] Started \"Monitor:Check\" (timeout: 5m, waited 3s in queue)."));
        assert!(failure.logs[1].ends_with("] Failed with error: error sending request"));
        let options = failure.options.unwrap_or_default();
        assert_eq!(options["timeout"], 300_000);
        assert_eq!(options["repeat"], json!({ "pattern": "* * * * *" }));
        assert_eq!(options["attempts"], 3);

        let unrun = unrun_failure(
            QueueName::Worker,
            &job,
            "no Rust executor for Gone:Job.",
            (Duration::ZERO, Duration::ZERO),
        );
        assert_eq!(unrun.reason, "no Rust executor for Gone:Job.");
        assert_eq!(
            unrun.stack.as_deref(),
            Some("Attempt 2: no Rust executor for Gone:Job.")
        );
        assert!(unrun.logs.is_empty());
        let options = unrun.options.unwrap_or_default();
        assert!(options.get("timeout").is_none());
        assert_eq!(
            options["backoff"],
            json!({ "type": "exponential", "delay": 0, "maxDelay": 0 })
        );

        // Secrets in BOTH the outermost error message and nested causes are scrubbed
        // from `reason`, `stack`, and `logs` before storage.
        #[derive(Debug)]
        struct SecretCause;
        impl std::fmt::Display for SecretCause {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("tcp connect refused with Authorization: Bearer tok_secret_9876543210")
            }
        }
        impl std::error::Error for SecretCause {}

        #[derive(Debug)]
        struct SecretOuter(SecretCause);
        impl std::fmt::Display for SecretOuter {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    "error sending request for url (https://reader:s3cr3tpass@hooks.example.com/in)",
                )
            }
        }
        impl std::error::Error for SecretOuter {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }

        let secret_err = HandlerError::failed_because(
            format!("delivery failed: {}", SecretOuter(SecretCause)),
            &SecretOuter(SecretCause),
        );
        let secret_run = AttemptRun::start(&job, "Webhook:Send", Duration::from_secs(60), None);
        let secret_failure = failed_attempt(
            QueueName::Worker,
            &job,
            "Webhook:Send",
            &secret_err,
            (Duration::from_secs(5), Duration::from_secs(60)),
            Duration::from_secs(30),
            secret_run,
        );
        assert!(
            !secret_failure.reason.contains("s3cr3tpass"),
            "{}",
            secret_failure.reason
        );
        let secret_stack = secret_failure.stack.unwrap_or_default();
        assert!(
            secret_stack.contains("Caused by: tcp connect refused"),
            "{secret_stack}"
        );
        assert!(!secret_stack.contains("s3cr3tpass"), "{secret_stack}");
        assert!(
            !secret_stack.contains("tok_secret_9876543210"),
            "{secret_stack}"
        );
        for line in &secret_failure.logs {
            assert!(!line.contains("s3cr3tpass"), "{line}");
            assert!(!line.contains("tok_secret_9876543210"), "{line}");
        }
    }

    #[test]
    fn a_job_says_the_options_it_ran_with() {
        let mut job = claimed(json!({ "dueAt": "not a time" }));
        assert_eq!(first_delay(&job), None);
        let options = job_options(
            QueueName::Worker,
            &job,
            first_delay(&job),
            (Duration::from_secs(5), Duration::from_secs(60)),
            Some(Duration::from_secs(300)),
            None,
        );
        let retention = QueueName::Worker.policy().retention;
        assert_eq!(options["attempts"], 3);
        assert_eq!(
            options["backoff"],
            json!({ "type": "exponential", "delay": 5000, "maxDelay": 60000 })
        );
        assert_eq!(options["timeout"], 300_000);
        assert_eq!(
            options["removeOnFail"]["count"],
            json!(retention.keep_failed_count)
        );
        assert!(options.get("priority").is_none());
        assert!(options.get("delay").is_none());
        assert!(options.get("repeat").is_none());
        assert!(options.get("jobId").is_none() && options.get("deduplication").is_none());

        let due_at = job.created_at.map(|at| at + ChronoDuration::seconds(60));
        job.payload = json!({ "dueAt": due_at.map(|at| at.to_rfc3339()) });
        job.priority = 2;
        job.max_attempts = 1;
        job.idempotency_key = Some("repeat:Cron:Job:1700000000000".to_string());
        assert_eq!(first_delay(&job), Some(Duration::from_secs(60)));
        let options = job_options(
            QueueName::Worker,
            &job,
            first_delay(&job),
            (Duration::from_secs(5), Duration::MAX),
            None,
            Some("*/5 * * * *"),
        );
        assert_eq!(options["attempts"], 1);
        assert!(options.get("backoff").is_none());
        assert_eq!(options["priority"], 2);
        assert_eq!(options["delay"], 60_000);
        assert_eq!(options["jobId"], "repeat:Cron:Job:1700000000000");
        assert_eq!(options["repeat"], json!({ "pattern": "*/5 * * * *" }));
        assert!(options.get("timeout").is_none());

        job.max_attempts = 4;
        job.idempotency_key = Some("monitor-42".to_string());
        let options = job_options(
            QueueName::Worker,
            &job,
            None,
            (Duration::from_secs(5), Duration::MAX),
            None,
            None,
        );
        assert_eq!(
            options["backoff"],
            json!({ "type": "exponential", "delay": 5000 })
        );
        assert_eq!(options["deduplication"], json!({ "id": "monitor-42" }));
        assert_eq!(keep_jobs(5, Some(60)), json!({ "count": 5, "age": 60 }));
        assert_eq!(keep_jobs(5, None), json!({ "count": 5 }));
    }
}
