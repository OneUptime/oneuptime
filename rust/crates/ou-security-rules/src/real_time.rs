//! Rules that run as events arrive (`RealTimeDetections.ts`, `RealTimeJobs.ts`): the events of a
//! write are read against the project's real-time rules before ClickHouse is asked, and those
//! that may match are queued for `DetectionRules:EvaluateRealTime`, which judges them a few
//! seconds later, once they can be read.
//!
//! The events are queued before they are stored (#18824): none is stored that its rules do not
//! hear of, whatever stops the server in between. A write whose events cannot be queued is not
//! made: whoever brought them brings them again. A job whose events were not stored after all
//! finds none, and ends. A write that queues nothing costs nothing but the reading.

use crate::reader::{is_unread, RuleReader};
use chrono::{DateTime, NaiveDateTime, TimeDelta, Utc};
use ou_jobs::{EnqueueJob, JobError, PgJobQueue};
use ou_security::sigma::screen::{screen_row, uses_regular_expression, ScreenVerdict};
use ou_security::sigma::{DetectionRuleDefinition, SigmaRule};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The job that judges what is queued here.
pub const REAL_TIME_JOB: &str = "DetectionRules:EvaluateRealTime";
/// The worker's queue, as `ou_workers::queues::QueueName::Worker` names it.
const WORKER_QUEUE: &str = "Worker";
/// The most rules a project runs in real time (`DETECTION_REAL_TIME_RULES_MAX`).
pub const MAX_REAL_TIME_RULES: i64 = 50;
/// How long the rules a process screens with are kept.
pub const RULES_CACHE_TTL: Duration = Duration::from_secs(30);
const MAX_CACHED_PROJECTS: usize = 10_000;
/// The events one job is for.
pub const EVENTS_PER_JOB: usize = 500;
/// How often the events of a write are looked for when only some of them can be read: the others
/// were taken out again meanwhile.
pub const MAX_ATTEMPTS: u32 = 5;
/// How often when none of them can, each wait twice as long as the one before: for a day. What
/// OneUptime accepted is stored that late when ClickHouse takes no rows for a while, or when the
/// server that has it on its disk is down.
pub const MAX_LOOKS: u32 = 14;
const FIRST_DELAY: Duration = Duration::from_secs(5);
/// A rule that counts waits for the rest of its window's events a little longer.
const WINDOWED_FIRST_DELAY: Duration = Duration::from_secs(10);
/// How often a job is tried whose events could not be judged, or what they matched not be written:
/// for 40 minutes, each wait twice as long as the one before. A database that is started again, or
/// whose standby takes over, is back by then.
const TRIES: i32 = 10;
/// How far behind the clock a scheduled run judges.
const EVALUATION_DELAY_IN_SECONDS: i64 = 120;
const MAX_LOOKBACK_IN_MINUTES: i64 = 24 * 60;

/// What a rule that cannot run in real time is told.
pub const REGULAR_EXPRESSION_PROBLEM: &str = "It uses a regular expression (|re), which only runs on a schedule: use contains, startswith or endswith to run it in real time.";

/// An event of a write (`RealTimeCandidate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    /// Its id.
    pub id: String,
    /// When it happened.
    pub time: DateTime<Utc>,
}

/// A rule and the places of the events it is given (`RealTimeJobRule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRule {
    /// The rule.
    pub rule_id: Uuid,
    /// Where its events are in the job's.
    pub events: Vec<usize>,
    /// Whether it counts over the windows of its interval.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub counts_in_windows: bool,
}

/// From one moment to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeRange {
    /// The first.
    pub start_time: DateTime<Utc>,
    /// The last.
    pub end_time: DateTime<Utc>,
}

/// What a job is for (`RealTimeJobData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealTimeJob {
    /// The project.
    pub project_id: Uuid,
    /// The events.
    #[serde(default)]
    pub events: Vec<Candidate>,
    /// How often they have been looked for, this time among them.
    #[serde(default = "first_attempt")]
    pub attempt: u32,
    /// The rules, each with its events.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<JobRule>,
    /// When the events were stored, to the second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrival: Option<TimeRange>,
    /// How many jobs before this one began it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub continued: u32,
    /// Whether a job before this one may have judged them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub judged_before: bool,
    /// For a rule just moved to real time: the rule...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<Uuid>,
    /// ...and the arrivals its schedule did not judge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<TimeRange>,
}

fn first_attempt() -> u32 {
    1
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(count: &u32) -> bool {
    *count == 0
}

impl RealTimeJob {
    /// Whether every rule of it counts over windows.
    pub fn counts_in_windows(&self) -> bool {
        !self.rules.is_empty() && self.rules.iter().all(|rule| rule.counts_in_windows)
    }

    fn delay(&self) -> Duration {
        if self.continued > 0 {
            return WINDOWED_FIRST_DELAY - FIRST_DELAY;
        }
        let first = if self.counts_in_windows() {
            WINDOWED_FIRST_DELAY
        } else {
            FIRST_DELAY
        };
        first * 2_u32.saturating_pow(self.attempt.clamp(1, MAX_LOOKS) - 1)
    }
}

/// The job as its queue takes it.
fn to_queue(job: &RealTimeJob, delay: Duration, key: String) -> EnqueueJob {
    let due = Utc::now() + TimeDelta::from_std(delay).unwrap_or_default();
    let mut queued = EnqueueJob::new(
        WORKER_QUEUE,
        json!({
            "jobName": REAL_TIME_JOB,
            "isScheduledRun": false,
            "dueAt": due.to_rfc3339(),
            "data": job,
        }),
    );
    queued.max_attempts = TRIES;
    queued.delay = delay;
    queued.idempotency_key = Some(key);
    queued
}

/// A job for the events of a write as its queue takes it.
fn events_to_queue(job: &RealTimeJob) -> EnqueueJob {
    let first = job.events.first().map_or("none", |event| event.id.as_str());
    let key = format!(
        "real-time-detection-{first}-{}-{}",
        job.attempt, job.continued
    );
    to_queue(job, job.delay(), key)
}

/// Queues a job (`RealTimeJobs.enqueue`).
///
/// # Errors
///
/// When the queue cannot be reached.
pub async fn enqueue(pool: &PgPool, job: &RealTimeJob) -> Result<(), JobError> {
    let queue = PgJobQueue::new(pool.clone());
    queue.enqueue(&events_to_queue(job)).await.map(|_| ())
}

/// The arrivals a rule moved to real time now is handed (`getRealTimeHandoverWindow`): from its
/// last scheduled run until every process screens with it.
pub fn handover_window(
    now: DateTime<Utc>,
    last_evaluated_at: Option<DateTime<Utc>>,
    interval_in_minutes: Option<i64>,
) -> TimeRange {
    let end_time = now + TimeDelta::seconds(35);
    let earliest = end_time - TimeDelta::minutes(MAX_LOOKBACK_IN_MINUTES);
    let start_time = last_evaluated_at.unwrap_or_else(|| {
        now - TimeDelta::seconds(EVALUATION_DELAY_IN_SECONDS)
            - TimeDelta::minutes(interval_in_minutes.unwrap_or(1).max(1))
    });
    TimeRange {
        start_time: start_time.max(earliest),
        end_time,
    }
}

/// The job that hands a rule the arrivals of `window` (`RealTimeJobs.enqueueHandover`), once its
/// events can be read. It is queued with the write that moves the rule to real time.
pub fn handover(project_id: Uuid, rule_id: Uuid, window: TimeRange) -> EnqueueJob {
    let until_end = (window.end_time - Utc::now()).to_std().unwrap_or_default();
    let job = RealTimeJob {
        rule_id: Some(rule_id),
        window: Some(window),
        ..events_job(project_id, Vec::new(), Vec::new(), None)
    };
    // The rest of a handover, queued while it runs, ends as it does.
    let key = format!(
        "real-time-handover-{rule_id}-{}-{}",
        window.start_time.timestamp_millis(),
        window.end_time.timestamp_millis()
    );
    let delay = until_end + Duration::from_secs(EVALUATION_DELAY_IN_SECONDS.unsigned_abs());
    to_queue(&job, delay, key)
}

/// Queues a [`handover`] on its own.
///
/// # Errors
///
/// When the queue cannot be reached.
pub async fn enqueue_handover(
    pool: &PgPool,
    project_id: Uuid,
    rule_id: Uuid,
    window: TimeRange,
) -> Result<(), JobError> {
    let queue = PgJobQueue::new(pool.clone());
    let job = handover(project_id, rule_id, window);
    queue.enqueue(&job).await.map(|_| ())
}

/// Why a rule cannot run in real time (`getRealTimeDetectionProblem`); `None` when it can.
pub fn real_time_problem(definition: &DetectionRuleDefinition) -> Option<&'static str> {
    definition
        .rules()
        .into_iter()
        .any(uses_regular_expression)
        .then_some(REGULAR_EXPRESSION_PROBLEM)
}

/// Whether a rule counts over the windows of its interval (`doesRealTimeRuleCountInWindows`).
pub fn counts_in_windows(
    definition: &DetectionRuleDefinition,
    threshold: Option<i64>,
    distinct_count_field: Option<&str>,
) -> bool {
    matches!(definition, DetectionRuleDefinition::Correlation { .. })
        || threshold.is_some_and(|threshold| threshold > 1)
        || distinct_count_field.is_some_and(|field| !field.trim().is_empty())
}

/// A rule as a write is screened with it.
#[derive(Debug)]
struct ScreenedRule {
    id: Uuid,
    rules: Vec<SigmaRule>,
    counts_in_windows: bool,
}

type ProjectRules = HashMap<Uuid, (Instant, Arc<Vec<ScreenedRule>>)>;
static RULES: LazyLock<Mutex<ProjectRules>> = LazyLock::new(|| Mutex::new(HashMap::new()));

async fn load_rules(pool: &PgPool, project_id: Uuid) -> Result<Vec<ScreenedRule>, String> {
    let unread = |error: sqlx::Error| format!("The real-time rules could not be read: {error}");
    let rows = sqlx::query(
        r#"SELECT "_id", "sigmaRuleYaml", "matchCountThreshold"::bigint AS "threshold", "distinctCountField"
           FROM "DetectionRule"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = true AND "isRealTime" = true
           ORDER BY "createdAt" DESC LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_REAL_TIME_RULES)
    .fetch_all(pool)
    .await
    .map_err(unread)?;
    let reader = RuleReader::new(pool, project_id);
    let mut rules = Vec::new();
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(unread)?;
        let yaml: Option<String> = row.try_get("sigmaRuleYaml").map_err(unread)?;
        let threshold: Option<i64> = row.try_get("threshold").map_err(unread)?;
        let distinct: Option<String> = row.try_get("distinctCountField").map_err(unread)?;
        match reader.parse(Some(id), yaml.as_deref().unwrap_or("")).await {
            Ok(definition) => rules.push(ScreenedRule {
                id,
                counts_in_windows: counts_in_windows(&definition, threshold, distinct.as_deref()),
                rules: definition.rules().into_iter().cloned().collect(),
            }),
            Err(error) if is_unread(&error) => return Err(error),
            Err(error) => {
                tracing::error!(rule_id = %id, error = %error, "RealTimeDetections: a rule could not be read");
            }
        }
    }
    Ok(rules)
}

async fn rules_of(pool: &PgPool, project_id: Uuid) -> Result<Arc<Vec<ScreenedRule>>, String> {
    if let Some((read_at, rules)) = RULES.lock().get(&project_id) {
        if read_at.elapsed() < RULES_CACHE_TTL {
            return Ok(Arc::clone(rules));
        }
    }
    let rules = Arc::new(load_rules(pool, project_id).await?);
    let mut projects = RULES.lock();
    if projects.len() >= MAX_CACHED_PROJECTS {
        projects.retain(|_, (read_at, _)| read_at.elapsed() < RULES_CACHE_TTL);
    }
    projects.insert(project_id, (Instant::now(), Arc::clone(&rules)));
    Ok(rules)
}

/// Forgets the rules this process screens with; a test that changes them does not wait for
/// their time to pass.
#[cfg(any(test, feature = "testkit"))]
pub fn forget_rules() {
    RULES.lock().clear();
}

/// A moment as a row keeps it: ClickHouse's text in UTC, or ISO 8601.
fn row_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?.trim();
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f"]
                .iter()
                .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
                .map(|at| at.and_utc())
        })
}

/// When rows were stored, to the second (`getRealTimeArrival`).
fn arrival_of(rows: &[&Value]) -> Option<TimeRange> {
    let stored: Vec<DateTime<Utc>> = rows
        .iter()
        .map(|row| row_time(row.get("createdAt")))
        .collect::<Option<_>>()?;
    let second = |ms: i64| DateTime::from_timestamp(ms, 0);
    let last = stored.iter().max()?;
    Some(TimeRange {
        start_time: second(stored.iter().min()?.timestamp())?,
        end_time: second(last.timestamp() + i64::from(last.timestamp_subsec_nanos() > 0))?,
    })
}

/// A job for the events of a write, not looked for yet.
fn events_job(
    project_id: Uuid,
    events: Vec<Candidate>,
    rules: Vec<JobRule>,
    arrival: Option<TimeRange>,
) -> RealTimeJob {
    RealTimeJob {
        project_id,
        events,
        attempt: 1,
        rules,
        arrival,
        continued: 0,
        judged_before: false,
        rule_id: None,
        window: None,
    }
}

/// The jobs a write's rows make for `rules`.
fn jobs_of(project_id: Uuid, rows: &[Value], rules: &[ScreenedRule]) -> Vec<RealTimeJob> {
    let mut candidates: BTreeMap<usize, Candidate> = BTreeMap::new();
    let mut given: Vec<(&ScreenedRule, Vec<usize>)> = Vec::new();
    for rule in rules {
        let mut matched = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            if rule
                .rules
                .iter()
                .all(|sigma| screen_row(sigma, row) == ScreenVerdict::No)
            {
                continue;
            }
            if let Entry::Vacant(candidate) = candidates.entry(index) {
                let id = row
                    .get("_id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty());
                let Some((id, time)) = id.zip(row_time(row.get("time"))) else {
                    continue;
                };
                let id = id.to_owned();
                candidate.insert(Candidate { id, time });
            }
            matched.push(index);
        }
        if !matched.is_empty() {
            given.push((rule, matched));
        }
    }
    let order: Vec<usize> = candidates.keys().copied().collect();
    order
        .chunks(EVENTS_PER_JOB)
        .map(|chunk| {
            let rules = given
                .iter()
                .filter_map(|(rule, matched)| {
                    let events: Vec<usize> = matched
                        .iter()
                        .filter_map(|index| chunk.binary_search(index).ok())
                        .collect();
                    (!events.is_empty()).then_some(JobRule {
                        rule_id: rule.id,
                        events,
                        counts_in_windows: rule.counts_in_windows,
                    })
                })
                .collect();
            let stored: Vec<&Value> = chunk.iter().filter_map(|index| rows.get(*index)).collect();
            let events = chunk
                .iter()
                .filter_map(|index| candidates.get(index).cloned())
                .collect();
            events_job(project_id, events, rules, arrival_of(&stored))
        })
        .collect()
}

/// Queues the events of a write for the project's real-time rules (`RealTimeDetections.screen`),
/// before they are stored: how many jobs it made. All of them are queued, or none is.
///
/// # Errors
///
/// When the rules cannot be read or the events not be queued. The write must not be made then:
/// nothing would look at its events for these rules.
pub async fn screen(pool: &PgPool, project_id: Uuid, rows: &[Value]) -> Result<u64, String> {
    if rows.is_empty() {
        return Ok(0);
    }
    let untold = |error: String| {
        format!("The events were not stored, since the project's rules that run in real time could not be told of them: {error}")
    };
    let rules = rules_of(pool, project_id).await.map_err(untold)?;
    let jobs = jobs_of(project_id, rows, &rules);
    let jobs: Vec<EnqueueJob> = jobs.iter().map(events_to_queue).collect();
    let queue = PgJobQueue::new(pool.clone());
    let queued = queue.enqueue_many(&jobs).await;
    queued.map_err(|error| untold(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security::sigma::parse_rule;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn rule(condition: &str, counts_in_windows: bool) -> Result<ScreenedRule, String> {
        Ok(ScreenedRule {
            id: Uuid::new_v4(),
            rules: vec![parse_rule(&format!(
                "detection:\n  s: {{{condition}}}\n  condition: s"
            ))?],
            counts_in_windows,
        })
    }

    fn row(id: usize, user: &str) -> Value {
        json!({
            "_id": format!("event-{id}"), "principalUser": user,
            "time": "2026-12-17 10:00:00.250", "createdAt": "2026-12-17 10:00:03",
        })
    }

    #[test]
    fn a_write_makes_jobs_of_the_events_its_rules_may_match() -> TestResult {
        let rows: Vec<Value> = (0..1200)
            .map(|index| row(index, if index % 2 == 0 { "ana" } else { "bob" }))
            .collect();
        let rules = [
            rule("user: ana", false)?,
            rule("user|re: .", true)?,
            rule("user: eve", true)?,
        ];
        let jobs = jobs_of(Uuid::nil(), &rows, &rules);
        assert_eq!(
            jobs.iter().map(|job| job.events.len()).collect::<Vec<_>>(),
            [500, 500, 200]
        );
        let first = &jobs[0];
        assert_eq!(first.rules.len(), 2);
        assert_eq!(first.rules[0].events[..3], [0, 2, 4]);
        assert_eq!(first.rules[1].events.len(), 500);
        assert_eq!(first.events[1].id, "event-1");
        assert!(!first.counts_in_windows());
        let stored = first.arrival.ok_or("when they were stored")?;
        assert_eq!(stored.start_time, stored.end_time);

        // However many there are.
        let many: Vec<Value> = (0..6_200).map(|index| row(index, "ana")).collect();
        let jobs = jobs_of(Uuid::nil(), &many, &rules[..1]);
        assert_eq!(
            jobs.iter().map(|job| job.events.len()).sum::<usize>(),
            6_200
        );

        // A row that cannot be found again is no candidate.
        let nameless = [json!({ "principalUser": "ana", "time": "2026-12-17 10:00:00" })];
        assert!(jobs_of(Uuid::nil(), &nameless, &rules).is_empty());
        Ok(())
    }

    #[test]
    fn a_job_is_written_as_the_worker_reads_it_and_waits_longer_each_time() -> TestResult {
        let mut job = jobs_of(Uuid::nil(), &[row(1, "ana")], &[rule("user: ana", true)?]).remove(0);
        let written = json!(job);
        assert_eq!(written["rules"][0]["countsInWindows"], true);
        assert_eq!(written["events"][0]["id"], "event-1");
        assert!(written.get("continued").is_none() && written.get("window").is_none());
        assert_eq!(serde_json::from_value::<RealTimeJob>(written)?, job);
        assert_eq!(job.delay(), Duration::from_secs(10));
        job.rules[0].counts_in_windows = false;
        assert_eq!(job.delay(), Duration::from_secs(5));
        job.attempt = 3;
        assert_eq!(job.delay(), Duration::from_secs(20));
        let looks = (1..=MAX_LOOKS).map(|attempt| {
            job.attempt = attempt;
            job.delay()
        });
        let looked_for = looks.sum::<Duration>();
        assert_eq!(looked_for.as_secs() / 3600, 22, "for about a day");
        job.continued = 1;
        assert_eq!(job.delay(), Duration::from_secs(5));
        Ok(())
    }

    #[test]
    fn a_rule_moved_to_real_time_is_handed_what_its_schedule_did_not_judge() -> TestResult {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default();
        let after_run = handover_window(now, Some(now - TimeDelta::minutes(7)), Some(5));
        assert_eq!(after_run.start_time, now - TimeDelta::minutes(7));
        assert_eq!(after_run.end_time, now + TimeDelta::seconds(35));
        let never_ran = handover_window(now, None, Some(5));
        assert_eq!(never_ran.start_time, now - TimeDelta::minutes(7));
        let long_off = handover_window(now, Some(now - TimeDelta::days(9)), None);
        assert_eq!(long_off.start_time, long_off.end_time - TimeDelta::days(1));
        Ok(())
    }
}
