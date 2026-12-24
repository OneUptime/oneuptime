//! Silence while it cannot be read when OneUptime itself was not receiving (#17766). After an
//! outage of OneUptime everything was silent for long, so nothing is called silent until that is
//! known. What is silent in truth is found by the next look.

use crate::anomalies::Project;
use crate::complete_monitoring::{
    build_evaluator_and_store, current_status, seed_monitor, seed_project_fixture,
    single_criteria_steps, SeededProject,
};
use crate::silent_servers::look_for_silent_servers;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::InMemoryCoreStore;
use ou_monitor::criteria::{judge_step_async, AsyncJudgeContext, JudgedMonitor};
use ou_monitor::criteria_types::{extra_check_on, monitor_type};
use ou_monitor::evaluator::EvaluationError;
use ou_monitor::incoming_jobs::{CheckHeartbeat, CHECK_HEARTBEAT};
use ou_monitor::incoming_request::INCOMING_REQUEST;
use ou_monitor::receiving_coverage::{record_receiving_heartbeat_at, ReceivingCoverage};
use ou_monitor::telemetry_monitor::{CheckServerOnlineStatusExecutor, TelemetryMonitorEvaluator};
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::JobExecutionResult;
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use serde_json::json;
use sqlx::PgPool;
use std::error::Error;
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
            evaluator,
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
            heartbeats,
            servers,
        }))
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
