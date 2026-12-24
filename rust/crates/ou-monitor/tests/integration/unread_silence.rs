//! Silence that nobody can judge yet: while it cannot be read when OneUptime itself was not
//! receiving (#17766), and after an outage of OneUptime, until whoever reports had the time to come
//! back (#18698). Nothing is called silent then. What is silent in truth is found by a later look.

use crate::anomalies::Project;
use crate::complete_monitoring::{
    build_evaluator_and_store, current_status, seed_monitor, seed_project_fixture,
    single_criteria_steps, SeededProject,
};
use crate::silent_servers::look_for_silent_servers;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::InMemoryCoreStore;
use ou_jobs::EnqueueJob;
use ou_monitor::criteria::{judge_step_async, AsyncJudgeContext, JudgedMonitor};
use ou_monitor::criteria_types::{extra_check_on, monitor_type};
use ou_monitor::evaluator::{EvaluationError, PgMonitorEvaluator};
use ou_monitor::incoming_jobs::{
    CheckHeartbeat, MonitorIngestQueueSink, MonitorSweepEvaluationJob, CHECK_HEARTBEAT,
};
use ou_monitor::incoming_request::INCOMING_REQUEST;
use ou_monitor::ingest_jobs::IngestJob;
use ou_monitor::receiving_coverage::{record_receiving_heartbeat_at, ReceivingCoverage};
use ou_monitor::telemetry_monitor::{CheckServerOnlineStatusExecutor, TelemetryMonitorEvaluator};
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::JobExecutionResult;
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::ops::Range;
use std::sync::Arc;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// Whether the record of when OneUptime was receiving can be read.
async fn set_readable(pool: &PgPool, is_readable: bool) -> TestResult {
    let rename = if is_readable {
        r#"ALTER TABLE "Away" RENAME TO "InstanceReceivingPeriod""#
    } else {
        r#"ALTER TABLE "InstanceReceivingPeriod" RENAME TO "Away""#
    };
    sqlx::query(rename).execute(pool).await?;
    Ok(())
}

/// OneUptime was receiving from `from` to `to`, and not before.
async fn received(pool: &PgPool, from: DateTime<Utc>, to: DateTime<Utc>) -> TestResult {
    record_receiving_heartbeat_at(pool, from).await?;
    sqlx::query(
        r#"UPDATE "InstanceReceivingPeriod" SET "lastReceivingAt" = $2 WHERE "startedAt" = $1"#,
    )
    .bind(from)
    .bind(to)
    .execute(pool)
    .await?;
    Ok(())
}

async fn incidents(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Incident""#)
        .fetch_one(pool)
        .await
}

/// Neither that nothing came nor that something did is met or over: the criteria is undecided,
/// so what it opened stays open and the status it set stays.
#[tokio::test]
async fn silence_is_undecided_while_oneuptimes_own_outages_cannot_be_read() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    // To the millisecond, as the database and the checks keep it.
    let now = DateTime::from_timestamp_millis(Utc::now().timestamp_millis()).ok_or("now")?;
    let hour_ago = now - ChronoDuration::hours(1);
    received(&pool, now - ChronoDuration::hours(2), now).await?;
    let check = json!({
        "incomingRequestReceivedAt": hour_ago,
        "emailReceivedAt": hour_ago,
        "requestReceivedAt": hour_ago,
    });
    let asks = [
        (
            INCOMING_REQUEST,
            "Incoming Request",
            ["Not Recieved In Minutes", "Recieved In Minutes"],
        ),
        (
            monitor_type::INCOMING_EMAIL,
            extra_check_on::EMAIL_RECEIVED_AT,
            ["Not Recieved In Minutes", "Recieved In Minutes"],
        ),
        (monitor_type::SERVER, "Is Online", ["False", "True"]),
    ];
    let coverage = ReceivingCoverage::new(pool.clone()).without_cache();
    for is_readable in [false, true] {
        if !is_readable {
            set_readable(&pool, false).await?;
        }
        for (monitor_type, check_on, [of_silence, of_a_sign]) in asks {
            for filter_type in [of_silence, of_a_sign] {
                let filters =
                    json!([{ "checkOn": check_on, "filterType": filter_type, "value": 10 }]);
                let steps = single_criteria_steps("step", "silence", &seeded, filters, None);
                let step = steps["value"]["monitorStepsInstanceArray"][0]["value"]
                    .as_object()
                    .ok_or("the step")?;
                let ctx = AsyncJudgeContext {
                    monitor: JudgedMonitor { monitor_type, now },
                    project_id: seeded.project_id,
                    monitor_id: Uuid::new_v4(),
                    probe_id: None,
                    monitoring_interval: None,
                    monitor_steps: &steps,
                    keep_response_content: false,
                    series_reader: None,
                    criteria_in_effect: None,
                    receiving_coverage: Some(&coverage),
                };
                let (verdict, _) = judge_step_async(&ctx, step, &check).await?;
                let said = format!("{monitor_type}: {check_on} {filter_type}");
                let is_met = is_readable && filter_type == of_silence;
                assert_eq!(verdict.first_met.is_some(), is_met, "{said}");
                let undecided: &[&str] = if is_readable { &[] } else { &["silence"] };
                assert_eq!(verdict.undecided_criteria_ids, undecided, "{said}");
            }
        }
        if !is_readable {
            set_readable(&pool, true).await?;
        }
    }
    Ok(())
}

/// A heartbeat monitor and a server that were last heard from at the same time, and the jobs that
/// look for silence.
struct Watched {
    _database: TestPgDatabase,
    pool: PgPool,
    seeded: SeededProject,
    store: Arc<InMemoryCoreStore>,
    monitors: Vec<Uuid>,
    coverage: ReceivingCoverage,
    evaluator: PgMonitorEvaluator,
    heartbeats: CheckHeartbeat,
    servers: CheckServerOnlineStatusExecutor,
}

impl Watched {
    async fn last_heard_from(at: DateTime<Utc>) -> Result<Option<Self>, TestError> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let seeded = seed_project_fixture(&pool).await?;
        let cache = Arc::new(LocalCacheBackend::new(100));
        let (evaluator, store) = build_evaluator_and_store(&pool, cache.clone())?;
        let coverage = ReceivingCoverage::new(pool.clone());
        let evaluator = evaluator
            .with_cache(cache.clone())
            .with_receiving_coverage(coverage.clone());
        let mut monitors = Vec::new();
        for (monitor_type, condition) in [
            (
                INCOMING_REQUEST,
                json!({ "checkOn": "Incoming Request", "filterType": "Not Recieved In Minutes", "value": 10 }),
            ),
            (
                monitor_type::SERVER,
                json!({ "checkOn": "Is Online", "filterType": "False" }),
            ),
        ] {
            let steps = single_criteria_steps("step", "silent", &seeded, json!([condition]), None);
            let monitor =
                seed_monitor(&pool, &store, &seeded, monitor_type, steps, None, true).await?;
            sqlx::query(
                r#"UPDATE "Monitor" SET "incomingMonitorRequestAsReceived" = $2,
                          "serverMonitorRequestReceivedAt" = $3 WHERE "_id" = $1"#,
            )
            .bind(monitor)
            .bind(json!({ "incomingRequestReceivedAt": at }))
            .bind(at)
            .execute(&pool)
            .await?;
            monitors.push(monitor);
        }
        let heartbeats = CheckHeartbeat::new(
            pool.clone(),
            evaluator.clone(),
            cache.clone(),
            cache.clone(),
        );
        let servers = CheckServerOnlineStatusExecutor::new(
            pool.clone(),
            evaluator.clone(),
            cache,
            Arc::new(LocalCacheBackend::new(100)),
        );
        Ok(Some(Self {
            _database: database,
            pool,
            seeded,
            store,
            monitors,
            coverage,
            evaluator,
            heartbeats,
            servers,
        }))
    }

    /// [`Self::last_heard_from`], of two that OneUptime could not hear while it was `away`.
    async fn of_an_outage(
        heard_at: DateTime<Utc>,
        away: Range<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<Option<Self>, TestError> {
        let watched = Self::last_heard_from(heard_at).await?;
        if let Some(Self { pool, .. }) = &watched {
            received(pool, away.start - ChronoDuration::hours(5), away.start).await?;
            received(pool, away.end, now).await?;
        }
        Ok(watched)
    }

    /// Looks for heartbeats that did not come: how many monitors were judged.
    async fn look_for_heartbeats(&self, now: DateTime<Utc>) -> Result<u64, HandlerError> {
        let run = WorkerJobContext::new(
            CHECK_HEARTBEAT,
            QueueName::WorkerCritical,
            json!({}),
            JobDeadline::none(),
        );
        Ok(self.heartbeats.sweep(&run, now).await?.judged)
    }

    async fn look_for_servers(&self) -> Result<JobExecutionResult, HandlerError> {
        look_for_silent_servers(&self.servers, JobDeadline::none()).await
    }

    /// [`Self::look_for_servers`], with the workers of the queue as the judges.
    async fn look_for_servers_through_the_queue(&self) -> TestResult {
        let queue = Arc::new(ChecksInQueue::default());
        let servers = self.servers.clone().with_sweep_queue(queue.clone());
        look_for_silent_servers(&servers, JobDeadline::none()).await?;
        let worker = MonitorSweepEvaluationJob::new(self.evaluator.clone());
        let checks = std::mem::take(&mut *queue.0.lock());
        for check in checks {
            worker.apply(&check).await?;
        }
        Ok(())
    }

    /// Which of the two are called offline: the heartbeat monitor, and the server.
    async fn offline(&self) -> Result<[bool; 2], TestError> {
        let offline = self.seeded.offline_status_id.to_string();
        let mut is_offline = [false; 2];
        for (monitor, is_offline) in self.monitors.iter().zip(&mut is_offline) {
            *is_offline = current_status(&self.store, *monitor).await? == offline;
        }
        Ok(is_offline)
    }

    /// Whether both are called offline, each with its incident, or neither is.
    async fn are_offline(&self) -> Result<bool, TestError> {
        let opened = incidents(&self.pool).await?;
        let mut statuses = Vec::new();
        for monitor in &self.monitors {
            statuses.push(current_status(&self.store, *monitor).await?);
        }
        let all_are = |status: Uuid| statuses.iter().all(|now| *now == status.to_string());
        if opened == 2 && all_are(self.seeded.offline_status_id) {
            return Ok(true);
        }
        if opened == 0 && all_are(self.seeded.online_status_id) {
            return Ok(false);
        }
        Err(format!("{opened} incidents, {statuses:?}").into())
    }
}

/// The checks that a run hands to the workers of the queue.
#[derive(Debug, Default)]
struct ChecksInQueue(Mutex<Vec<Value>>);

#[async_trait]
impl MonitorIngestQueueSink for ChecksInQueue {
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, String> {
        self.enqueue_many(std::slice::from_ref(job)).await?;
        Ok(None)
    }

    async fn enqueue_many(&self, jobs: &[EnqueueJob]) -> Result<u64, String> {
        let checks = jobs.iter().map(|job| job.payload["data"].clone());
        self.0.lock().extend(checks);
        Ok(jobs.len() as u64)
    }
}

/// Both are silent in truth, for an hour. The jobs that look for that open nothing while it cannot
/// be read whether it was OneUptime that was away; the next ones find both.
#[tokio::test]
async fn a_failed_read_opens_no_incident_and_the_next_look_finds_what_is_silent() -> TestResult {
    let now = Utc::now();
    let hour_ago = now - ChronoDuration::hours(1);
    let Some(watched) = Watched::last_heard_from(hour_ago).await? else {
        return Ok(());
    };
    received(&watched.pool, now - ChronoDuration::hours(2), now).await?;

    set_readable(&watched.pool, false).await?;
    assert_eq!(watched.look_for_heartbeats(now).await?, 0);
    let failed = watched.look_for_servers().await;
    assert!(failed.is_err(), "{failed:?}");
    assert!(!watched.are_offline().await?);

    set_readable(&watched.pool, true).await?;
    assert_eq!(watched.look_for_heartbeats(now).await?, 1);
    watched.look_for_servers().await?;
    assert!(watched.are_offline().await?);
    Ok(())
}

/// OneUptime was off for five hours (#17954). The jobs that look for silence run as it starts,
/// before it has said that it receives again, and page nobody for these hours. What is silent for
/// as long as it may be from then on is found.
#[tokio::test]
async fn after_hours_away_the_first_look_opens_nothing() -> TestResult {
    let now = Utc::now();
    let left_at = now - ChronoDuration::hours(5);
    let Some(watched) = Watched::last_heard_from(left_at).await? else {
        return Ok(());
    };
    received(&watched.pool, left_at - ChronoDuration::hours(5), left_at).await?;
    watched.look_for_heartbeats(now).await?;
    watched.look_for_servers().await?;
    assert!(!watched.are_offline().await?);

    // It has been back for twenty minutes, and neither has said anything.
    received(&watched.pool, now - ChronoDuration::minutes(20), now).await?;
    watched.coverage.clear_cache();
    watched.look_for_heartbeats(now).await?;
    watched.look_for_servers().await?;
    assert!(watched.are_offline().await?);
    Ok(())
}

/// OneUptime was away for two hours, and an agent of a release before 18.8 may pause for more than
/// five minutes before it reports again (#18698). Its server is called offline once it had that
/// time. Nobody waits for the server of a newer agent, which asks again within two minutes, or for
/// one that was silent before OneUptime was away.
#[tokio::test]
async fn a_server_is_not_called_offline_before_its_agent_had_the_time_to_report() -> TestResult {
    const AWAY: i64 = 2 * 60 * 60;
    let before = -AWAY - 20;
    // The agent's release, when the server was last heard of and when it is looked for, both in
    // seconds after OneUptime was back, and whether it is offline.
    for (release, heard, looked, is_offline) in [
        (Some("18.7.6"), before, 310, false),
        (None, before, 310, false),
        (Some("18.7.6"), before, 380, true),
        (None, before, 380, true),
        // The report came in the last moment.
        (Some("18.7.6"), 350, 380, false),
        (Some("18.8.0"), before, 310, true),
        (Some("18.7.6"), -AWAY - 600, 150, true),
    ] {
        for is_queued in [false, true] {
            let now = Utc::now();
            let back_at = now - ChronoDuration::seconds(looked);
            let heard_at = back_at + ChronoDuration::seconds(heard);
            let away = back_at - ChronoDuration::seconds(AWAY)..back_at;
            let Some(watched) = Watched::of_an_outage(heard_at, away, now).await? else {
                return Ok(());
            };
            sqlx::query(r#"UPDATE "Monitor" SET "serverMonitorResponse" = $2 WHERE "_id" = $1"#)
                .bind(watched.monitors[1])
                .bind(json!({ "agentVersion": release }))
                .execute(&watched.pool)
                .await?;
            if is_queued {
                watched.look_for_servers_through_the_queue().await?;
            } else {
                watched.look_for_servers().await?;
            }
            let [_, found] = watched.offline().await?;
            assert_eq!(found, is_offline, "{release:?}: {heard}, {looked}");
        }
    }
    Ok(())
}

/// A job that calls every nine minutes is watched with a window of ten. The call that was due in a
/// short outage of OneUptime is lost, for the job sends nothing twice, and the next one comes nine
/// minutes later: nobody is paged before it had the time to come (#18698).
#[tokio::test]
async fn a_call_that_was_lost_in_an_outage_is_no_silence() -> TestResult {
    // When it was last heard of and when it is looked for, both in seconds after OneUptime was
    // back, and whether it is offline.
    for (heard, looked, is_offline) in [
        (-630, 420, false),
        // The next one came.
        (450, 500, false),
        (450, 1_200, true),
        // It did not come.
        (-630, 730, true),
        // It was silent before OneUptime was away.
        (-900, 60, true),
    ] {
        let now = Utc::now();
        let back_at = now - ChronoDuration::seconds(looked);
        let heard_at = back_at + ChronoDuration::seconds(heard);
        let away = back_at - ChronoDuration::seconds(150)..back_at;
        let Some(watched) = Watched::of_an_outage(heard_at, away, now).await? else {
            return Ok(());
        };
        watched.look_for_heartbeats(now).await?;
        let [found, _] = watched.offline().await?;
        assert_eq!(found, is_offline, "{heard}, {looked}");
    }
    Ok(())
}

/// "Fewer than one log in five minutes" is true of every service while OneUptime was away. The
/// check fails while that cannot be read, so its queue tries it again.
#[tokio::test]
async fn too_few_logs_open_nothing_while_oneuptimes_own_outages_cannot_be_read() -> TestResult {
    let Some(project) = Project::with_tables(&["LogItemV3", "MonitorLogV4"]).await? else {
        return Ok(());
    };
    let (pool, now) = (&project.pool, project.now);
    let too_few = json!({ "checkOn": "Log Count", "filterType": "Less Than", "value": 1 });
    let of_any = json!({ "telemetryServiceIds": [], "lastXSecondsOfLogs": 300 });
    let monitor = project
        .monitor(monitor_type::LOGS, ("logMonitor", of_any), too_few)
        .await?;
    // What was read is not kept, for the record changes below.
    let coverage = ReceivingCoverage::new(pool.clone()).without_cache();
    let evaluator = project.telemetry.evaluator().clone();
    let telemetry = TelemetryMonitorEvaluator::new(
        pool.clone(),
        project.clickhouse.clone(),
        evaluator.with_receiving_coverage(coverage),
    );

    // OneUptime was away for an hour, until four minutes ago.
    let minutes_ago = |minutes: i64| now - ChronoDuration::minutes(minutes);
    received(pool, minutes_ago(120), minutes_ago(64)).await?;
    received(pool, minutes_ago(4), now).await?;
    set_readable(pool, false).await?;
    let failed = telemetry.evaluate_monitor(monitor, now).await;
    assert!(
        matches!(failed, Err(EvaluationError::Database(_))),
        "{failed:?}"
    );
    set_readable(pool, true).await?;
    let check = telemetry.evaluate_monitor(monitor, now).await?;
    assert!(check.incidents_opened.is_empty(), "OneUptime was away");
    assert_eq!(incidents(pool).await?, 0);

    // It was there all the time: nothing was sent.
    sqlx::query(r#"DELETE FROM "InstanceReceivingPeriod""#)
        .execute(pool)
        .await?;
    received(pool, minutes_ago(120), now).await?;
    let check = telemetry.evaluate_monitor(monitor, now).await?;
    assert_eq!(check.incidents_opened.len(), 1);
    Ok(())
}
