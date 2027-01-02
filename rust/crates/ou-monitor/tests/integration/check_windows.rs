//! Which window a check of a telemetry monitor judges (issue #17413): the one that ended when the
//! check was due, however late it runs. The checks here go the way of production: the scheduler
//! looks for what is due and queues it, and a worker takes it from the queue.

use crate::anomalies::Project;
use crate::complete_monitoring::worker_of;
use chrono::{DateTime, Duration as ChronoDuration, SubsecRound, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_domain_core::MonitorStore;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_model_hooks::monitoring_interval::telemetry_next_run_at;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::telemetry_monitor::{
    telemetry_evaluation_job, TelemetryMonitorEvaluator, TELEMETRY_EVALUATION_QUEUE,
    TELEMETRY_MONITOR_EVALUATION_JOB,
};
use ou_workers::{JobProcessOutcome, WorkerRuntime};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;
type Window = (DateTime<Utc>, DateTime<Utc>);

/// When a monitor's check is due, and when it was last queued.
type Stamps = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);

const MINUTE: ChronoDuration = ChronoDuration::minutes(1);

/// A server with monitors that open an incident for any error in the logs of the last minute.
struct Server {
    project: Project,
    worker: WorkerRuntime,
    service: Uuid,
    /// The time the test runs, at a whole millisecond as due times are.
    now: DateTime<Utc>,
}

impl Server {
    async fn open() -> Result<Option<Self>, TestError> {
        let tables = ["LogItemV3", "MonitorLogV4"];
        let Some(project) = Project::with_tables(&tables).await? else {
            return Ok(None);
        };
        let worker = worker_of(Arc::new(project.telemetry.clone())).await?;
        Ok(Some(Self {
            worker,
            service: Uuid::new_v4(),
            now: project.now.trunc_subsecs(3),
            project,
        }))
    }

    async fn monitor(&self, interval: Option<&str>) -> Result<Uuid, TestError> {
        let monitor = self.monitor_over(60).await?;
        sqlx::query(r#"UPDATE "Monitor" SET "monitoringInterval" = $2 WHERE "_id" = $1"#)
            .bind(monitor)
            .bind(interval)
            .execute(&self.project.pool)
            .await?;
        Ok(monitor)
    }

    /// A monitor that looks at the last `seconds`, every minute.
    async fn monitor_over(&self, seconds: i64) -> Result<Uuid, TestError> {
        let any_error = json!({ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 });
        let of_service = json!({
            "telemetryServiceIds": [self.service.to_string()], "lastXSecondsOfLogs": seconds,
        });
        let config = ("logMonitor", of_service);
        self.project
            .monitor(monitor_type::LOGS, config, any_error)
            .await
    }

    async fn log_errors(&self, times: &[DateTime<Utc>]) -> TestResult {
        let error = json!({ "severityText": "Error", "body": "checkout failed" });
        let of_service = |at: &DateTime<Utc>| {
            let error = error.clone();
            self.project.row(self.service, "time", *at, error)
        };
        let rows: Vec<Value> = times.iter().map(of_service).collect();
        self.project.insert("LogItemV3", &rows).await
    }

    /// How many checks the scheduler queues when it looks at a time.
    async fn look(&self, at: DateTime<Utc>) -> Result<usize, TestError> {
        Ok(self.project.telemetry.enqueue_all_due_monitors(at).await?)
    }

    /// Runs the checks that wait in the queue, and says how many there were.
    async fn work(&self) -> Result<usize, TestError> {
        let mut ran = 0;
        while let Some(outcome) = run_one(&self.worker).await? {
            if !succeeded(&outcome) {
                return Err(format!("a check failed: {outcome:?}").into());
            }
            ran += 1;
        }
        Ok(ran)
    }

    /// A worker that looks anew, at each check, for what waits to be stored.
    async fn worker_without_cache(&self) -> Result<WorkerRuntime, TestError> {
        let project = &self.project;
        let coverage = ReceivingCoverage::new(project.pool.clone()).without_cache();
        let evaluator = project.telemetry.evaluator().clone();
        let telemetry = TelemetryMonitorEvaluator::new(
            project.pool.clone(),
            project.clickhouse.clone(),
            evaluator.with_receiving_coverage(coverage),
        );
        worker_of(Arc::new(telemetry)).await
    }

    /// Leaves in the queue what a server received at `since` and has not stored yet, if anything,
    /// and nothing else.
    async fn waits_to_be_stored(&self, since: Option<DateTime<Utc>>) -> TestResult {
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.project.pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "created_at", "updated_at")
               SELECT 'Telemetry', '{}'::jsonb, 'queued', $1, $1 WHERE $1 IS NOT NULL"#,
        )
        .bind(since)
        .execute(&self.project.pool)
        .await?;
        Ok(())
    }

    /// Queues the check of a monitor that was due at `due_at`.
    async fn queue_check(&self, monitor: Uuid, due_at: DateTime<Utc>) -> TestResult {
        let queue = PgJobQueue::new(self.project.pool.clone());
        let ids = (self.project.seeded.project_id, monitor);
        let queued = queue
            .enqueue(&telemetry_evaluation_job(ids, due_at))
            .await?;
        queued.map(|_| ()).ok_or_else(|| "a job".into())
    }

    /// The checks that wait in the queue: the end of the window of each, by its monitor.
    async fn waiting(&self) -> Result<Vec<(Uuid, DateTime<Utc>)>, TestError> {
        let waiting: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT "payload" #>> '{data,monitorId}', "payload" ->> 'dueAt'
               FROM "ou_jobs" WHERE "status" = 'queued' ORDER BY "id""#,
        )
        .fetch_all(&self.project.pool)
        .await?;
        waiting
            .iter()
            .map(|(monitor, due_at)| Ok((monitor.parse()?, due_at.parse()?)))
            .collect()
    }

    async fn stamps(&self, monitor: Uuid) -> Result<Stamps, TestError> {
        let stamps = sqlx::query_as(
            r#"SELECT "telemetryMonitorNextMonitorAt", "telemetryMonitorLastMonitorAt"
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&self.project.pool)
        .await?;
        Ok(stamps)
    }

    async fn is_due_at(&self, monitor: Uuid, at: Option<DateTime<Utc>>) -> TestResult {
        sqlx::query(
            r#"UPDATE "Monitor" SET "telemetryMonitorNextMonitorAt" = $2 WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .bind(at)
        .execute(&self.project.pool)
        .await?;
        Ok(())
    }

    /// What the log says of the first `count` checks of a monitor, in the order they ran. It is
    /// written beside a check, so it may be a moment behind.
    async fn checks(&self, monitor: Uuid, count: usize) -> Result<Vec<Value>, TestError> {
        let query =
            format!("SELECT logBody FROM MonitorLogV4 WHERE monitorId = '{monitor}' ORDER BY time");
        for _ in 0..100 {
            let checks: Vec<Value> = self.project.clickhouse.query_json_rows(&query).await?;
            if checks.len() >= count {
                let bodies = checks.iter().filter_map(|check| check["logBody"].as_str());
                return Ok(bodies.map(serde_json::from_str).collect::<Result<_, _>>()?);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(format!("the log has fewer than {count} checks").into())
    }

    async fn only_check(&self, monitor: Uuid) -> Result<Value, TestError> {
        let mut checks = self.checks(monitor, 1).await?;
        assert_eq!(checks.len(), 1);
        Ok(checks.remove(0))
    }
}

async fn run_one(worker: &WorkerRuntime) -> Result<Option<JobProcessOutcome>, TestError> {
    Ok(worker.process_next_job(TELEMETRY_EVALUATION_QUEUE).await?)
}

fn succeeded(outcome: &JobProcessOutcome) -> bool {
    matches!(
        outcome,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    )
}

/// How long the check still waits, or `None` when it judged.
fn wait_of(outcome: Option<JobProcessOutcome>) -> Result<Option<Duration>, TestError> {
    match outcome {
        Some(JobProcessOutcome::WaitsItsTurn { wait, .. }) => Ok(Some(wait)),
        Some(outcome) if succeeded(&outcome) => Ok(None),
        outcome => Err(format!("a check failed: {outcome:?}").into()),
    }
}

fn time_in(check: &Value, place: &str) -> Result<DateTime<Utc>, TestError> {
    let time = check.pointer(place).and_then(Value::as_str);
    Ok(time.ok_or(format!("no {place} in {check}"))?.parse()?)
}

/// The window a check judged, as its log entry says it.
fn window_of(check: &Value) -> Result<Window, TestError> {
    let window = &check["evaluationSummary"]["judgedWindow"];
    assert_eq!(window["includesEnd"], false, "{check}");
    Ok((time_in(window, "/startsAt")?, time_in(window, "/endsAt")?))
}

/// An error every seven seconds. The scheduler looks every ten seconds, so a check is queued up to
/// ten seconds after it was due, and then waits for minutes. Each error is in the window of one
/// check: with a window that ended when a check ran, and checks that were due a minute after the
/// one before had run, those of ten seconds in every seventy were in none.
#[tokio::test]
async fn every_error_is_in_the_window_of_one_check() -> TestResult {
    let Some(server) = Server::open().await? else {
        return Ok(());
    };
    let monitor = server.monitor(None).await?;
    let start = server.now - MINUTE * 10;
    let errors: Vec<DateTime<Utc>> = (0..70)
        .map(|number| start - MINUTE + ChronoDuration::seconds(7 * number))
        .collect();
    server.log_errors(&errors).await?;

    for tick in 0..=36 {
        server
            .look(start + ChronoDuration::seconds(10 * tick))
            .await?;
        let (due_next, _) = server.stamps(monitor).await?;
        server.work().await?;
        // A check changes nothing about when the next one is due.
        assert_eq!(server.stamps(monitor).await?.0, due_next);
    }

    // The monitor is new at the start. From then on it is checked at its own moment of every
    // minute, by the minute before that.
    let own_moment = telemetry_next_run_at(&monitor.to_string(), None, start);
    let ends = (0..6).map(|minutes| own_moment + MINUTE * minutes);
    let expected: Vec<Window> = [start]
        .into_iter()
        .chain(ends)
        .map(|end| (end - MINUTE, end))
        .collect();
    let checks = server.checks(monitor, expected.len()).await?;
    let judged: Vec<Window> = checks.iter().map(window_of).collect::<Result<_, _>>()?;
    assert_eq!(judged, expected);

    let errors_in = |(from, until): Window| {
        let in_window = |at: &&DateTime<Utc>| from <= **at && **at < until;
        errors.iter().filter(in_window).count()
    };
    for (check, window) in checks.iter().zip(&expected) {
        assert_eq!(check["logCount"], errors_in(*window), "{window:?}");
    }
    let counted: u64 = checks[1..]
        .iter()
        .filter_map(|check| check["logCount"].as_u64())
        .sum();
    let since_the_first = (own_moment - MINUTE, own_moment + MINUTE * 5);
    assert_eq!(counted, errors_in(since_the_first) as u64);
    Ok(())
}

/// ClickHouse does not answer one server when a check is due. Its queue tries the check again
/// later, on another server, and that one judges the window the check was due for.
#[tokio::test]
async fn a_check_that_is_tried_again_judges_the_same_window() -> TestResult {
    let Some(server) = Server::open().await? else {
        return Ok(());
    };
    let monitor = server.monitor(None).await?;
    let due_at = server.now - MINUTE * 5;
    assert_eq!(server.look(due_at).await?, 1);

    let project = &server.project;
    let nobody = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:9"))?;
    let evaluator = project.telemetry.evaluator().clone();
    let cut_off = TelemetryMonitorEvaluator::new(project.pool.clone(), nobody, evaluator);
    let other_worker = worker_of(Arc::new(cut_off)).await?;
    let first_try = run_one(&other_worker).await?.ok_or("a check")?;
    assert!(!succeeded(&first_try), "{first_try:?}");

    // It waits a few seconds before it is tried again.
    sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = NOW() WHERE "status" = 'queued'"#)
        .execute(&project.pool)
        .await?;
    assert_eq!(server.work().await?, 1);
    let check = server.only_check(monitor).await?;
    assert_eq!(window_of(&check)?, (due_at - MINUTE, due_at));
    Ok(())
}

/// A check that is late by less than its interval was due when its monitor says. A new monitor
/// says nothing. And when the check after it is due as well, the monitor was switched off or no
/// server ran: both are due now, and what went by is not judged.
#[tokio::test]
async fn a_check_that_is_late_keeps_its_window_until_the_next_one_is_due() -> TestResult {
    let Some(server) = Server::open().await? else {
        return Ok(());
    };
    let now = server.now;
    let intervals = [
        (None, MINUTE),
        (Some("*/5 * * * *"), MINUTE * 5),
        (Some("0 * * * *"), MINUTE * 60),
    ];
    let mut expected = BTreeMap::new();
    for (interval, length) in intervals {
        for (says, is_late) in [("nothing", false), ("late", true), ("went by", false)] {
            let monitor = server.monitor(interval).await?;
            // The monitor's latest own moment.
            let latest = telemetry_next_run_at(&monitor.to_string(), interval, now - length);
            let stored = match says {
                "nothing" => None,
                "late" => Some(latest),
                _ => Some(latest - length),
            };
            server.is_due_at(monitor, stored).await?;
            let due_at = if is_late { latest } else { now };
            expected.insert(monitor, (due_at, latest + length));
        }
    }

    assert_eq!(server.look(now).await?, expected.len());
    let waiting: BTreeMap<Uuid, DateTime<Utc>> = server.waiting().await?.into_iter().collect();
    assert_eq!(waiting.len(), expected.len());
    for (monitor, (due_at, next_at)) in expected {
        assert_eq!(waiting.get(&monitor), Some(&due_at));
        assert_eq!(server.stamps(monitor).await?, (Some(next_at), Some(now)));
    }
    Ok(())
}

/// Somebody saved monitors before they set them up. Their checks read nothing and are over, and
/// none of them comes before the checks of others again.
#[tokio::test]
async fn monitors_that_are_not_set_up_take_their_turn_like_any_other() -> TestResult {
    let Some(server) = Server::open().await? else {
        return Ok(());
    };
    let mut monitors = Vec::new();
    for _ in 0..4 {
        monitors.push(server.monitor(None).await?);
    }
    let not_set_up = &monitors[1..];
    sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = NULL WHERE "_id" = ANY($1)"#)
        .bind(not_set_up)
        .execute(&server.project.pool)
        .await?;

    for minutes in 0..3 {
        let at = server.now - MINUTE * (10 - minutes);
        assert_eq!(server.look(at).await?, monitors.len());
        for monitor in &monitors {
            let next_at = telemetry_next_run_at(&monitor.to_string(), None, at);
            assert_eq!(server.stamps(*monitor).await?, (Some(next_at), Some(at)));
        }
        assert_eq!(server.look(at).await?, 0);
        assert_eq!(server.work().await?, monitors.len());
    }
    Ok(())
}

/// Two servers look for what is due at the same moment.
#[tokio::test]
async fn two_servers_queue_a_check_once() -> TestResult {
    let Some(server) = Server::open().await? else {
        return Ok(());
    };
    let mut expected = BTreeMap::new();
    for _ in 0..20 {
        let monitor = server.monitor(None).await?;
        let due_at = telemetry_next_run_at(&monitor.to_string(), None, server.now - MINUTE);
        server.is_due_at(monitor, Some(due_at)).await?;
        expected.insert(monitor, due_at);
    }
    let (one, other) = tokio::join!(server.look(server.now), server.look(server.now));
    assert_eq!(one? + other?, expected.len());
    let waiting = server.waiting().await?;
    assert_eq!(waiting.len(), expected.len());
    assert_eq!(BTreeMap::from_iter(waiting), expected);
    Ok(())
}

/// A monitor has one check at a time. The one after it is queued once that has ended, for the
/// window it was due for. A queue that takes no check leaves it due as well.
#[tokio::test]
async fn a_check_waits_for_the_one_before_it() -> TestResult {
    let Some(server) = Server::open().await? else {
        return Ok(());
    };
    let monitor = server.monitor(None).await?;
    let start = server.now - MINUTE * 10;
    assert_eq!(server.look(start).await?, 1);
    let second = telemetry_next_run_at(&monitor.to_string(), None, start);
    let due = (Some(second), Some(start));

    // The first check waits, and then runs.
    let seconds = ChronoDuration::seconds;
    assert_eq!(server.look(second + seconds(5)).await?, 0);
    assert_eq!(server.stamps(monitor).await?, due);
    let queue = PgJobQueue::new(server.project.pool.clone());
    let lease = Duration::from_secs(30);
    let running = queue
        .claim_next(TELEMETRY_EVALUATION_QUEUE.as_str(), "worker", lease)
        .await?
        .ok_or("the first check")?;
    assert_eq!(server.look(second + seconds(15)).await?, 0);
    assert_eq!(server.stamps(monitor).await?, due);
    assert!(queue.ack(running.id, "worker").await?);

    let rename = |from: &str, to: &str| {
        let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&server.project.pool)
    };
    rename("ou_jobs", "ou_jobs_away").await?;
    assert!(server.look(second + seconds(25)).await.is_err());
    assert_eq!(server.stamps(monitor).await?, due);
    rename("ou_jobs_away", "ou_jobs").await?;

    let look = second + seconds(35);
    assert_eq!(server.look(look).await?, 1);
    assert_eq!(server.waiting().await?, [(monitor, second)]);
    let stamps = server.stamps(monitor).await?;
    assert_eq!(stamps, (Some(second + MINUTE), Some(look)));
    Ok(())
}

/// The clock of the server that queued a check runs ahead, or the check says nothing of when it
/// was due. No window ends in the future.
#[tokio::test]
async fn a_window_ends_now_at_the_latest() -> TestResult {
    let Some(server) = Server::open().await? else {
        return Ok(());
    };
    let monitor = server.monitor(None).await?;
    let queue = PgJobQueue::new(server.project.pool.clone());
    let before = Utc::now().trunc_subsecs(3);
    for due_at in [json!(before + MINUTE * 5), Value::Null] {
        let check = json!({
            "jobName": TELEMETRY_MONITOR_EVALUATION_JOB,
            "dueAt": due_at,
            "data": { "monitorId": monitor },
        });
        let check = EnqueueJob::new(TELEMETRY_EVALUATION_QUEUE.as_str(), check);
        queue.enqueue(&check).await?.ok_or("a job")?;
        assert_eq!(server.work().await?, 1);
    }
    let after = Utc::now();
    for check in server.checks(monitor, 2).await? {
        let (_, end) = window_of(&check)?;
        assert!(
            (before..=after).contains(&end),
            "{end} of {before} to {after}"
        );
    }
    Ok(())
}

/// Logs that a server has received wait to be stored. A check judges what is stored: once logs
/// have waited for more than a minute, its window ends where those that wait begin (#18654). Logs
/// that came after the check was due are not of its window.
///
/// The monitor goes offline, and has an incident, when the check runs, whatever the end of its
/// window.
#[tokio::test]
async fn a_window_ends_where_the_stored_logs_end() -> TestResult {
    let Some(server) = Server::open().await? else {
        return Ok(());
    };
    let project = &server.project;
    let worker = server.worker_without_cache().await?;
    let due_at = server.now - MINUTE * 5;
    let seconds = ChronoDuration::seconds;
    let errors: Vec<DateTime<Utc>> = (0..20).map(|n| due_at - seconds(10 * n + 1)).collect();
    server.log_errors(&errors).await?;

    for (waiting_since, window_end) in [
        (due_at + seconds(30), due_at),
        (due_at - seconds(30), due_at - seconds(30)),
        (due_at - seconds(90), due_at - seconds(90)),
    ] {
        server.waits_to_be_stored(Some(waiting_since)).await?;
        let monitor = server.monitor(None).await?;
        assert_eq!(server.look(due_at).await?, 1);
        let before = Utc::now().trunc_subsecs(3);
        let outcome = run_one(&worker).await?.ok_or("a check")?;
        assert!(succeeded(&outcome), "{outcome:?}");

        let check = server.only_check(monitor).await?;
        assert_eq!(window_of(&check)?, (window_end - MINUTE, window_end));
        assert_eq!(check["logCount"], 6);
        let judged_at = time_in(&check, "/evaluationSummary/evaluatedAt")?;
        assert!(judged_at >= before, "{judged_at}");
        let store = &project.store;
        let statuses = store.list_monitor_timeline(&monitor.to_string()).await?;
        let went_offline = statuses.last().ok_or("a status")?;
        assert_eq!(went_offline.starts_at_ms, judged_at.timestamp_millis());
        let declared_at: DateTime<Utc> = sqlx::query_scalar(
            r#"SELECT COALESCE(i."declaredAt", i."createdAt") FROM "Incident" i
               JOIN "IncidentMonitor" m ON m."incidentId" = i."_id" WHERE m."monitorId" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&project.pool)
        .await?;
        assert!(declared_at >= before, "{declared_at}");
    }
    Ok(())
}

/// Agents send what they gathered every ten seconds, so the last lines of a window arrive after it
/// has ended. A monitor that looks at the last minute every minute reads them only once: its check
/// waits for them (#17730).
#[tokio::test]
async fn a_line_that_arrives_late_is_counted() -> TestResult {
    let Some(server) = Server::open().await? else {
        return Ok(());
    };
    let monitor = server.monitor(None).await?;
    let seconds = ChronoDuration::seconds;
    let due_at = Utc::now().trunc_subsecs(3) - seconds(12);
    server.queue_check(monitor, due_at).await?;
    let wait = wait_of(run_one(&server.worker).await?)?.ok_or("it judged at once")?;
    assert!(wait <= Duration::from_secs(8), "{wait:?}");
    assert_eq!(server.waiting().await?, [(monitor, due_at)]);

    server.log_errors(&[due_at - seconds(1)]).await?;
    let mut has_judged = false;
    for _ in 0..300 {
        let outcome = run_one(&server.worker).await?;
        if outcome.is_some() && wait_of(outcome)?.is_none() {
            has_judged = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(has_judged);
    let check = server.only_check(monitor).await?;
    assert_eq!(window_of(&check)?, (due_at - MINUTE, due_at));
    assert_eq!(check["logCount"], 1);
    Ok(())
}

/// A check waits only when the one after it does not read the end of its window again.
#[tokio::test]
async fn only_a_check_that_no_later_one_makes_up_for_waits() -> TestResult {
    let Some(server) = Server::open().await? else {
        return Ok(());
    };
    for (window, waits) in [(30, true), (60, true), (120, false), (300, false)] {
        let monitor = server.monitor_over(window).await?;
        let due_at = Utc::now() - ChronoDuration::seconds(5);
        server.waits_to_be_stored(None).await?;
        server.queue_check(monitor, due_at).await?;
        let wait = wait_of(run_one(&server.worker).await?)?;
        assert_eq!(wait.is_some(), waits, "{window}: {wait:?}");
    }
    Ok(())
}

/// Logs that a server had received ten seconds after the end of a window are stored before its
/// check judges, unless that takes more than a minute.
#[tokio::test]
async fn a_check_waits_for_what_is_still_being_stored() -> TestResult {
    let Some(server) = Server::open().await? else {
        return Ok(());
    };
    let worker = server.worker_without_cache().await?;
    let seconds = ChronoDuration::seconds;
    for (late, received, waits) in [
        (30, Some(5), true),
        (30, Some(15), false),
        (30, None, false),
        (70, Some(5), false),
    ] {
        let monitor = server.monitor(None).await?;
        let due_at = Utc::now() - seconds(late);
        let received_at = received.map(|after| due_at + seconds(after));
        server.waits_to_be_stored(received_at).await?;
        server.queue_check(monitor, due_at).await?;
        let wait = wait_of(run_one(&worker).await?)?;
        assert_eq!(wait.is_some(), waits, "{late} {received:?}: {wait:?}");
    }
    Ok(())
}
