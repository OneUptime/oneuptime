//! The scheduled jobs, by what their runs say of them (#14399, Node's
//! `ScheduledJobsHealth.ts`): the check `scheduled-jobs`, and what the
//! Scheduled Jobs page of OneUptime Health lists
//! (`GET /api/admin/health/scheduled-jobs`).
//!
//! The server that runs the background jobs' code knows which jobs it
//! schedules, and each run leaves how it ended in PostgreSQL: the worker hands
//! both over ([`ScheduledJobsSource`]), so nothing here is worked out from a
//! lease a job may hold. A job that has not started for three of its
//! intervals does not run; one whose last three runs failed, or were skipped
//! as the run before was still going, is said too. A server that does not
//! run the jobs' code, or whose records cannot be read, says which.

use std::fmt::Debug;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_config::setup::InstallKind;
use ou_log_redaction::scrub_secrets_from_message;
use serde_json::{json, Value};

use crate::health_catalogue::{catalogue, finding, FindingBuilder, HealthFinding};
use crate::health_history::iso;
use crate::status_health::InstallationHealthLevel;

/// The check's `InstallationHealthCheck`.
pub const SCHEDULED_JOBS_CHECK: &str = "scheduled-jobs";

/// The findings the check can find, by kind.
pub const SCHEDULED_JOBS_FINDINGS: [&str; 3] = [
    "scheduled-job-not-running",
    "scheduled-job-failing",
    "scheduled-job-skipped",
];

/// Runs in a row that must fail, or be skipped, before a job is said to keep
/// failing (`SCHEDULED_JOB_RUNS_IN_A_ROW`).
const RUNS_IN_A_ROW: i64 = 3;
/// Intervals a job may go without starting before it is said not to run, and
/// the grace beside them (`SCHEDULED_JOB_MISSED_INTERVALS`,
/// `SCHEDULED_JOB_NOT_RUNNING_GRACE_MS`).
const MISSED_INTERVALS: i32 = 3;
const NOT_RUNNING_GRACE: Duration = Duration::minutes(1);
/// The most jobs a finding names; the page lists them all
/// (`SCHEDULED_JOB_FINDING_MAX_NAMES`).
const MAX_NAMES: usize = 8;

/// A job's record of its runs, as each run left it (`ScheduledJobRunRecord`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobRunRecord {
    /// The last time its schedule ran it: a run that started, or one skipped.
    pub attempted_at: Option<DateTime<Utc>>,
    /// How that last time ended: `success`, `failed`, `timed-out`, `skipped`.
    pub outcome: Option<String>,
    /// When the last run that started did.
    pub started_at: Option<DateTime<Utc>>,
    /// When it finished.
    pub finished_at: Option<DateTime<Utc>>,
    /// How long it took.
    pub duration_ms: Option<i64>,
    /// The last run that succeeded.
    pub succeeded_at: Option<DateTime<Utc>>,
    /// The last run that failed or ran past its time limit.
    pub failed_at: Option<DateTime<Utc>>,
    /// The first line of its error.
    pub error: Option<String>,
    /// Runs in a row that failed: none since the last success.
    pub failures_in_a_row: i64,
    /// Runs in a row skipped because the previous run was still going.
    pub skips_in_a_row: i64,
}

/// A scheduled job, as a server registers it, with the record of its runs
/// (`ScheduledJob`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledJob {
    /// Its name.
    pub name: String,
    /// Its schedule, a cron expression, as registered.
    pub schedule: String,
    /// The queue its runs are queued on.
    pub queue: String,
    /// On-call paging, escalations, heartbeat checks.
    pub is_critical: bool,
    /// The job that runs it, when it has no schedule of its own.
    pub dispatched_by: Option<String>,
    /// The longest gap between two runs of its schedule; `None` when it could not be read.
    pub interval: Option<Duration>,
    /// `None` while no run of it is recorded.
    pub record: Option<JobRunRecord>,
}

/// The scheduled jobs of this server, and since when their runs are recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledJobsRead {
    /// Every one.
    pub jobs: Vec<ScheduledJob>,
    /// Since when runs are recorded: a job with no record is judged from then.
    pub records_since: DateTime<Utc>,
}

/// Why the jobs could not be read (`ScheduledJobsNotCheckedReason`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduledJobsUnread {
    /// The server that answered does not run the background jobs' code.
    NoJobsHere,
    /// PostgreSQL, which holds the records, could not be read: why.
    RecordsUnreadable(String),
}

impl ScheduledJobsUnread {
    fn name(&self) -> &'static str {
        match self {
            Self::NoJobsHere => "no-jobs-here",
            Self::RecordsUnreadable(_) => "records-unreadable",
        }
    }
}

/// Where the scheduled jobs and the records of their runs are read: the
/// worker that registers them. A server without one runs no job.
#[async_trait]
pub trait ScheduledJobsSource: Send + Sync + Debug {
    /// Reads every job this server schedules, with the record of its runs.
    async fn read(&self, now: DateTime<Utc>) -> Result<ScheduledJobsRead, ScheduledJobsUnread>;
}

/// What a job's runs say of it, the worst first (`ScheduledJobState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    /// It has not started for three of its intervals: since when.
    NotRunning(DateTime<Utc>),
    Failing,
    Skipped,
    NoRunYet,
    Ok,
}

impl State {
    fn rank(self) -> u8 {
        match self {
            Self::NotRunning(_) => 0,
            Self::Failing => 1,
            Self::Skipped => 2,
            Self::NoRunYet => 3,
            Self::Ok => 4,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::NotRunning(_) => "not-running",
            Self::Failing => "failing",
            Self::Skipped => "skipped",
            Self::NoRunYet => "no-run-yet",
            Self::Ok => "ok",
        }
    }
}

/// What `job`'s runs say of it at `now`: the worst that holds (`judge`).
fn judge(job: &ScheduledJob, records_since: DateTime<Utc>, now: DateTime<Utc>) -> State {
    let record = job.record.as_ref();
    let attempted_at = record.and_then(|record| record.attempted_at);
    if let Some(interval) = job
        .interval
        .filter(|interval| job.dispatched_by.is_none() && *interval > Duration::zero())
    {
        let since = attempted_at.unwrap_or(records_since);
        if now - since > interval * MISSED_INTERVALS + NOT_RUNNING_GRACE {
            return State::NotRunning(since);
        }
    }
    match record {
        Some(record) if record.failures_in_a_row >= RUNS_IN_A_ROW => State::Failing,
        Some(record) if record.skips_in_a_row >= RUNS_IN_A_ROW => State::Skipped,
        _ if attempted_at.is_none() => State::NoRunYet,
        _ => State::Ok,
    }
}

/// What the Scheduled Jobs page reads (`getScheduledJobsAnswer`): every job,
/// the worst first, or why they could not be listed.
pub fn scheduled_jobs_answer(
    read: &Result<ScheduledJobsRead, ScheduledJobsUnread>,
    now: DateTime<Utc>,
) -> Value {
    let read = match read {
        Ok(read) => read,
        Err(unread) => {
            return json!({
                "isChecked": false,
                "reason": unread.name(),
                "recordsSince": Value::Null,
                "checkedAt": iso(now),
                "jobs": [],
            });
        }
    };
    let mut jobs: Vec<(State, &ScheduledJob)> = read
        .jobs
        .iter()
        .map(|job| (judge(job, read.records_since, now), job))
        .collect();
    jobs.sort_by(|(left_state, left), (right_state, right)| {
        left_state
            .rank()
            .cmp(&right_state.rank())
            .then(right.is_critical.cmp(&left.is_critical))
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    let at = |time: Option<DateTime<Utc>>| time.map(iso);
    json!({
        "isChecked": true,
        "reason": Value::Null,
        "recordsSince": iso(read.records_since),
        "checkedAt": iso(now),
        "jobs": jobs.into_iter().map(|(state, job)| json!({
            "name": job.name,
            "schedule": job.schedule,
            "queue": job.queue,
            "isCritical": job.is_critical,
            "dispatchedBy": job.dispatched_by,
            "intervalMs": job.interval.map(|interval| interval.num_milliseconds()),
            "record": job.record.as_ref().map(|record| json!({
                "attemptedAt": at(record.attempted_at),
                "outcome": record.outcome,
                "startedAt": at(record.started_at),
                "finishedAt": at(record.finished_at),
                "durationMs": record.duration_ms,
                "succeededAt": at(record.succeeded_at),
                "failedAt": at(record.failed_at),
                "error": record.error.as_deref().map(scrub_secrets_from_message),
                "failuresInARow": record.failures_in_a_row,
                "skipsInARow": record.skips_in_a_row,
            })),
            "state": state.name(),
            "notRunningSince": match state {
                State::NotRunning(since) => Some(iso(since)),
                _ => None,
            },
        })).collect::<Vec<Value>>(),
    })
}

/// The names a finding lists: the first eight, then an ellipsis (`listNames`).
fn names_of(jobs: &[&ScheduledJob]) -> String {
    let names: Vec<&str> = jobs
        .iter()
        .take(MAX_NAMES)
        .map(|job| job.name.as_str())
        .collect();
    let more = if jobs.len() > MAX_NAMES { ", …" } else { "" };
    format!("{}{more}", names.join(", "))
}

/// The jobs that are wrong (`scheduledJobFindings`): those that do not run,
/// but on a queue nothing works, whose own finding says so
/// (`stalled_queues`); those whose last runs failed; those whose last runs
/// were skipped. Critical jobs come first, and make the first two something
/// to fix.
pub fn scheduled_job_findings(
    read: &ScheduledJobsRead,
    stalled_queues: &[String],
    now: DateTime<Utc>,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let judged: Vec<(State, &ScheduledJob)> = read
        .jobs
        .iter()
        .map(|job| (judge(job, read.records_since, now), job))
        .collect();
    let of = |wanted: u8, rank: &dyn Fn(State, &ScheduledJob) -> i64| {
        let mut jobs: Vec<(State, &ScheduledJob)> = judged
            .iter()
            .copied()
            .filter(|(state, _)| state.rank() == wanted)
            .collect();
        jobs.sort_by_key(|(state, job)| {
            (
                std::cmp::Reverse(job.is_critical),
                std::cmp::Reverse(rank(*state, job)),
            )
        });
        jobs
    };
    let runs_of = |job: &ScheduledJob, skipped: bool| {
        job.record.as_ref().map_or(0, |record| {
            if skipped {
                record.skips_in_a_row
            } else {
                record.failures_in_a_row
            }
        })
    };
    let catalogue = catalogue();
    let built = |id: &str, jobs: &[&ScheduledJob], group: &str, is_fix: bool| {
        let built = finding(
            id,
            if is_fix {
                InstallationHealthLevel::Fix
            } else {
                InstallationHealthLevel::Warn
            },
            install_kind,
        )
        .admin_path(catalogue.admin_path("scheduledJobs"))
        .guide_path(catalogue.guide("scheduledJobs"));
        if jobs.len() == 1 {
            built
                .words(catalogue.word(&format!("{group}.one")))
                .value("job", jobs[0].name.clone())
        } else {
            built
                .words(catalogue.word(&format!("{group}.several")))
                .value("names", names_of(jobs))
                .plural(
                    "jobs",
                    catalogue.plural("severalScheduledJobs", jobs.len() as u64),
                )
        }
    };
    let runs =
        |count: i64| catalogue.plural("scheduledJobRuns", u64::try_from(count).unwrap_or_default());
    let is_any_critical = |jobs: &[&ScheduledJob]| jobs.iter().any(|job| job.is_critical);
    let mut findings: Vec<FindingBuilder> = Vec::new();

    let not_running: Vec<(State, &ScheduledJob)> = of(0, &|state, _| match state {
        State::NotRunning(since) => (now - since).num_milliseconds(),
        _ => 0,
    })
    .into_iter()
    .filter(|(_, job)| !stalled_queues.contains(&job.queue))
    .collect();
    if let Some((State::NotRunning(since), _)) = not_running.first() {
        let jobs: Vec<&ScheduledJob> = not_running.iter().map(|(_, job)| *job).collect();
        let mut one = built(
            "scheduled-job-not-running",
            &jobs,
            "scheduledJobNotRunning",
            is_any_critical(&jobs),
        );
        if jobs.len() == 1 {
            one = one.time("time", *since);
        }
        findings.push(one);
    }

    let failing: Vec<&ScheduledJob> = of(1, &|_, job| runs_of(job, false))
        .into_iter()
        .map(|(_, job)| job)
        .collect();
    if let Some(worst) = failing.first() {
        let error = worst
            .record
            .as_ref()
            .and_then(|record| record.error.as_deref())
            .map(|error| scrub_secrets_from_message(error.trim()))
            .filter(|error| !error.is_empty())
            .unwrap_or_else(|| "-".to_string());
        findings.push(
            built(
                "scheduled-job-failing",
                &failing,
                "scheduledJobFailing",
                is_any_critical(&failing),
            )
            .value("job", worst.name.clone())
            .value("error", error)
            .plural("runs", runs(runs_of(worst, false))),
        );
    }

    let skipped: Vec<&ScheduledJob> = of(2, &|_, job| runs_of(job, true))
        .into_iter()
        .map(|(_, job)| job)
        .collect();
    if let Some(worst) = skipped.first() {
        let mut one = built(
            "scheduled-job-skipped",
            &skipped,
            "scheduledJobSkipped",
            false,
        );
        if skipped.len() == 1 {
            one = one.plural("runs", runs(runs_of(worst, true)));
        }
        findings.push(one);
    }
    findings.into_iter().map(FindingBuilder::build).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIND: InstallKind = InstallKind::DockerCompose;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_797_500_000, 0).unwrap_or_default()
    }

    fn job(name: &str, minutes_ago: Option<i64>) -> ScheduledJob {
        ScheduledJob {
            name: name.to_string(),
            schedule: "* * * * *".to_string(),
            queue: "Worker".to_string(),
            is_critical: false,
            dispatched_by: None,
            interval: Some(Duration::minutes(1)),
            record: minutes_ago.map(|minutes| JobRunRecord {
                attempted_at: Some(now() - Duration::minutes(minutes)),
                outcome: Some("success".to_string()),
                ..JobRunRecord::default()
            }),
        }
    }

    fn read(jobs: Vec<ScheduledJob>, recorded_for_minutes: i64) -> ScheduledJobsRead {
        ScheduledJobsRead {
            jobs,
            records_since: now() - Duration::minutes(recorded_for_minutes),
        }
    }

    fn with(job: ScheduledJob, change: impl FnOnce(&mut JobRunRecord)) -> ScheduledJob {
        let mut record = job.record.clone().unwrap_or_default();
        change(&mut record);
        ScheduledJob {
            record: Some(record),
            ..job
        }
    }

    #[test]
    fn a_job_that_missed_three_of_its_intervals_does_not_run() {
        let jobs = read(
            vec![
                job("On:Time", Some(1)),
                job("Within:Grace", Some(4)),
                job("Late:Job", Some(5)),
            ],
            600,
        );
        let found = scheduled_job_findings(&jobs, &[], now(), KIND);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "scheduled-job-not-running");
        assert_eq!(found[0].level, InstallationHealthLevel::Warn);
        assert!(
            found[0]
                .sentence
                .starts_with("The scheduled job Late:Job has not run since 20"),
            "{}",
            found[0].sentence
        );
        // Its queue's own finding says why, when no server works that queue.
        assert!(scheduled_job_findings(&jobs, &["Worker".to_string()], now(), KIND).is_empty());

        // Never run: judged from when runs are recorded, and not at all when
        // another job runs it, or its schedule cannot be read.
        let mut critical = job("Page:Someone", None);
        critical.is_critical = true;
        let mut dispatched = job("Dispatched:Job", None);
        dispatched.dispatched_by = Some("OwnerNotifications:Dispatch".to_string());
        let mut unread = job("Odd:Schedule", None);
        unread.interval = None;
        let jobs = vec![critical, job("Late:Job", Some(9)), dispatched, unread];
        assert_eq!(
            scheduled_job_findings(&read(jobs.clone(), 2), &[], now(), KIND)
                .iter()
                .map(|finding| finding.sentence.contains("Late:Job"))
                .collect::<Vec<bool>>(),
            [true]
        );
        let found = scheduled_job_findings(&read(jobs, 60), &[], now(), KIND);
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert_eq!(
            found[0].sentence,
            "2 scheduled jobs have not run for three of their intervals or more: Page:Someone, Late:Job."
        );
    }

    #[test]
    fn jobs_whose_last_runs_failed_or_were_skipped_are_said() {
        let failing = |name: &str, runs: i64, error: &str| {
            with(job(name, Some(0)), |record| {
                record.failures_in_a_row = runs;
                record.error = Some(error.to_string());
            })
        };
        let skipped =
            |name: &str, runs: i64| with(job(name, Some(0)), |record| record.skips_in_a_row = runs);
        let one = scheduled_job_findings(
            &read(
                vec![
                    failing("Twice:Failed", 2, "no"),
                    failing("Mail:Send", 4, "refused: password=hunter2"),
                    skipped("Slow:Job", 3),
                ],
                600,
            ),
            &[],
            now(),
            KIND,
        );
        assert_eq!(one.len(), 2);
        assert!(one[0].sentence.starts_with(
            "The scheduled job Mail:Send failed its last 4 runs. The last error: refused"
        ));
        assert!(!one[0].sentence.contains("hunter2"));
        assert!(one[1]
            .sentence
            .contains("Slow:Job was skipped its last 3 runs"));

        let mut critical = failing("Page:Someone", 3, " ");
        critical.is_critical = true;
        let mut many: Vec<ScheduledJob> = (0..9)
            .map(|n| failing(&format!("Job:{n}"), 10, "x"))
            .collect();
        many.push(critical);
        many.extend([skipped("Slow:One", 3), skipped("Slow:Two", 9)]);
        let several = scheduled_job_findings(&read(many, 600), &[], now(), KIND);
        assert_eq!(several[0].level, InstallationHealthLevel::Fix);
        assert!(
            several[0]
                .sentence
                .starts_with("10 scheduled jobs keep failing: Page:Someone, Job:0,")
                && several[0]
                    .sentence
                    .contains(", …. Page:Someone failed its last 3 runs, the last with: -"),
            "{}",
            several[0].sentence
        );
        assert!(several[1].sentence.contains("Slow:Two, Slow:One"));
        assert_eq!(several[1].level, InstallationHealthLevel::Warn);
        for finding in one.iter().chain(&several) {
            assert!(!finding.sentence.contains("{{"), "{}", finding.sentence);
            assert_eq!(
                finding.admin_path.as_deref(),
                Some("/admin/health/scheduled-jobs")
            );
        }
    }

    #[test]
    fn the_page_lists_every_job_the_worst_first_or_why_it_lists_none() {
        let mut critical = job("Zed:Critical", Some(0));
        critical.is_critical = true;
        let answer = scheduled_jobs_answer(
            &Ok(read(
                vec![
                    job("Fine:Job", Some(0)),
                    critical,
                    job("New:Job", None),
                    job("Late:Job", Some(30)),
                    with(job("Bad:Job", Some(0)), |record| {
                        record.failures_in_a_row = 5;
                        record.error = Some("token: abc123".to_string());
                        record.duration_ms = Some(12);
                    }),
                ],
                1,
            )),
            now(),
        );
        assert_eq!(answer["isChecked"], true);
        assert_eq!(answer["reason"], Value::Null);
        let jobs = answer["jobs"].as_array().cloned().unwrap_or_default();
        let listed: Vec<(&str, &str)> = jobs
            .iter()
            .filter_map(|job| Some((job["name"].as_str()?, job["state"].as_str()?)))
            .collect();
        assert_eq!(
            listed,
            [
                ("Late:Job", "not-running"),
                ("Bad:Job", "failing"),
                ("New:Job", "no-run-yet"),
                ("Zed:Critical", "ok"),
                ("Fine:Job", "ok"),
            ]
        );
        assert!(jobs[0]["notRunningSince"].is_string());
        assert_eq!(jobs[0]["intervalMs"], 60_000);
        assert_eq!(jobs[1]["record"]["durationMs"], 12);
        assert_eq!(jobs[1]["record"]["error"], "token: [REDACTED]");
        assert_eq!(jobs[2]["record"], Value::Null);

        for (unread, reason) in [
            (ScheduledJobsUnread::NoJobsHere, "no-jobs-here"),
            (
                ScheduledJobsUnread::RecordsUnreadable("refused".to_string()),
                "records-unreadable",
            ),
        ] {
            let answer = scheduled_jobs_answer(&Err(unread), now());
            assert_eq!(answer["isChecked"], false);
            assert_eq!(answer["reason"], reason);
            assert_eq!(answer["jobs"], json!([]));
        }
    }
}
