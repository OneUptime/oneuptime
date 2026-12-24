//! Checks of one monitor that arrive together (#17161). Each is judged, also when ClickHouse
//! takes a second for every row, and one that cannot be is given up where people see it.

use crate::complete_monitoring::{
    attach_probe, build_evaluator_and_store, current_status, seed_monitor, seed_probe_row,
    seed_project_fixture, single_criteria_steps,
};
use crate::ingest_jobs::{job_state, worker};
use crate::wave3_monitor_turn2::RecordingLogWriter;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::{DistributedLock, LocalCacheBackend};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::testing::fresh_pool;
use ou_jobs::{NackOutcome, PgJobQueue};
use ou_monitor::evaluator::{evaluation_lock_key, Evaluation, EvaluationError, PgMonitorEvaluator};
use ou_monitor::incoming_jobs::{IncomingRequestJob, MonitorSweepEvaluationJob};
use ou_monitor::incoming_request::INCOMING_REQUEST;
use ou_monitor::incoming_secrets::SecretGate;
use ou_monitor::ingest_jobs::{ingest_job, register, IngestJob, ProbeCheckJob, QUEUE};
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys};
use ou_monitor::telemetry_monitor::{IncomingEmailIngestJob, ServerMonitorIngestJob};
use ou_workers::JobProcessOutcome;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::error::Error;
use std::fmt::{Debug, Write as _};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tracing::field::Field;
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// A ClickHouse that takes `pause` for whatever it is sent, and says the same to all of it.
pub(super) async fn clickhouse_that_says(
    pause: Duration,
    status: &'static str,
    said: &'static str,
) -> TestResult<ClickHouseClient> {
    let (clickhouse, _) = clickhouse_that_notes(pause, status, said).await?;
    Ok(clickhouse)
}

/// [`clickhouse_that_says`], and all it was sent.
pub(super) async fn clickhouse_that_notes(
    pause: Duration,
    status: &'static str,
    said: &'static str,
) -> TestResult<(ClickHouseClient, Arc<Mutex<Vec<String>>>)> {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let notes = Arc::clone(&sent);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{said}",
        said.len()
    );
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let (answer, notes) = (answer.clone(), Arc::clone(&notes));
            tokio::spawn(async move {
                let mut received = Vec::new();
                let mut chunk = [0_u8; 16 * 1024];
                while let Ok(Ok(length @ 1..)) =
                    tokio::time::timeout(pause, socket.read(&mut chunk)).await
                {
                    received.extend_from_slice(&chunk[..length]);
                }
                let received = String::from_utf8_lossy(&received).into_owned();
                notes.lock().push(received);
                let _ = socket.write_all(answer.as_bytes()).await;
            });
        }
    });
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new(url))?;
    Ok((clickhouse, sent))
}

/// A ClickHouse that takes a second for whatever it is sent, and has nothing to read.
async fn slow_clickhouse() -> TestResult<ClickHouseClient> {
    let slow = clickhouse_that_says(Duration::from_secs(1), "200 OK", "").await?;
    Ok(slow.writing_behind())
}

/// Evaluates `checks` of a monitor at the same moment, each as often as the queue tries it.
async fn evaluate_at_once(
    evaluator: &PgMonitorEvaluator,
    monitor_type: &'static str,
    checks: Vec<Value>,
) -> TestResult<Vec<Evaluation>> {
    let mut evaluations = JoinSet::new();
    for check in checks {
        let evaluator = evaluator.clone();
        evaluations.spawn(async move {
            let mut attempts = 1..=3;
            loop {
                let now = Utc::now();
                let evaluated = match monitor_type {
                    "Server" => evaluator.evaluate_server_monitor(&check, None, now).await,
                    "Incoming Email" => evaluator.evaluate_incoming_email(&check, None, now).await,
                    _ => evaluator.evaluate_probe_response(&check, now).await,
                };
                attempts.next();
                match evaluated {
                    Err(EvaluationError::Locked(_)) if !attempts.is_empty() => {}
                    evaluated => return evaluated,
                }
            }
        });
    }
    let mut judged = Vec::new();
    while let Some(evaluated) = evaluations.join_next().await {
        judged.push(evaluated??);
    }
    Ok(judged)
}

#[tokio::test]
async fn checks_that_arrive_together_are_all_judged() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let evaluator = evaluator.with_clickhouse(slow_clickhouse().await?);
    let down = seeded.offline_status_id.to_string();

    // All 24 probes have to say it, and each keeps whether the page spoke of maintenance.
    let is_down = json!([{ "checkOn": "Is Online", "filterType": "False" }]);
    let mut steps = single_criteria_steps("step", "down", &seeded, is_down, None);
    let criteria = &mut steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]
        ["value"]["monitorCriteriaInstanceArray"];
    criteria.as_array_mut().ok_or("the criteria")?.insert(
        0,
        json!({
            "_type": "MonitorCriteriaInstance",
            "value": {
                "id": "maintenance", "name": "Maintenance", "filterCondition": "All",
                "filters": [{
                    "checkOn": "Response Body", "filterType": "Contains", "value": "maintenance",
                    "evaluateOverTime": true,
                    "evaluateOverTimeOptions": {
                        "timeValueInMinutes": 5, "evaluateOverTimeType": "All Values",
                    },
                }],
            },
        }),
    );
    let monitor = seed_monitor(&pool, &store, &seeded, "API", steps, None, true).await?;
    let mut checks = Vec::new();
    for _ in 0..24 {
        let probe = seed_probe_row(&pool, seeded.project_id, "Probe", "connected", false).await?;
        attach_probe(&pool, seeded.project_id, monitor, probe, true).await?;
        checks.push(json!({
            "monitorId": monitor, "probeId": probe, "monitorStepId": "step",
            "isOnline": false, "responseTimeInMs": 40, "responseBody": "no route",
        }));
    }
    let judged = evaluate_at_once(&evaluator, "API", checks).await?;
    let opened: usize = judged.iter().map(|one| one.incidents_opened.len()).sum();
    assert_eq!((judged.len(), opened), (24, 1));
    assert_eq!(current_status(&store, monitor).await?, down);

    // One of 24 reports that an agent kept while it had no network has the CPU at 99%.
    let is_busy =
        json!([{ "checkOn": "CPU Usage (in %)", "filterType": "Greater Than", "value": 90 }]);
    let steps = single_criteria_steps("step", "busy", &seeded, is_busy, None);
    let monitor = seed_monitor(&pool, &store, &seeded, "Server", steps, None, true).await?;
    let reports = (0..24).map(|report| {
        json!({
            "monitorId": monitor, "hostname": "web-1", "requestReceivedAt": Utc::now(),
            "basicInfrastructureMetrics": {
                "cpuMetrics": { "percentUsed": if report == 7 { 99 } else { 10 }, "cores": 2 },
            },
        })
    });
    let judged = evaluate_at_once(&evaluator, "Server", reports.collect()).await?;
    let opened: usize = judged.iter().map(|one| one.incidents_opened.len()).sum();
    assert_eq!((judged.len(), opened), (24, 1));

    // An incident for each email, and at most 20 of them in an hour.
    let is_failure =
        json!([{ "checkOn": "Email Subject", "filterType": "Contains", "value": "failed" }]);
    let mut steps = single_criteria_steps("step", "failed", &seeded, is_failure, None);
    steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]["value"]
        ["monitorCriteriaInstanceArray"][0]["value"]["openForEveryEmail"] = json!(true);
    let monitor = seed_monitor(&pool, &store, &seeded, "Incoming Email", steps, None, true).await?;
    let emails = (0..24).map(|email| {
        json!({
            "monitorId": monitor, "emailFrom": "backup@example.com",
            "emailTo": "monitor@example.com", "emailSubject": format!("Backup {email} failed"),
            "emailBody": "See the log.", "emailReceivedAt": Utc::now(),
            "emailHeaders": { "message-id": format!("<{email}@example.com>") },
        })
    });
    let judged = evaluate_at_once(&evaluator, "Incoming Email", emails.collect()).await?;
    let opened: usize = judged.iter().map(|one| one.incidents_opened.len()).sum();
    assert_eq!((judged.len(), opened), (24, 20));
    Ok(())
}

/// A criteria that looks back counts the check being judged, once: whether its row is in the
/// database already or is written behind it.
#[tokio::test]
async fn a_window_over_time_has_the_check_that_is_judged_in_it() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let tables = ["MetricItemV3", "MonitorLogV4"];
    let Some((_ch, clickhouse)) = fresh_clickhouse_tables(&tables).await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    // A first check of 100 and, 50 seconds later, a second one of 900: what is asked of the last
    // minutes, whether the first check alone is met, and whether both are.
    let windows = [
        ("Average", json!({}), "Equal To", 100, true, false),
        ("Average", json!({}), "Equal To", 500, false, true),
        ("Sum", json!({}), "Equal To", 100, true, false),
        ("Sum", json!({}), "Equal To", 1000, false, true),
        ("Maximum Value", json!({}), "Equal To", 100, true, false),
        ("Maximum Value", json!({}), "Equal To", 900, false, true),
        ("Minimum Value", json!({}), "Equal To", 100, true, true),
        (
            "Percentile",
            json!({ "percentile": 50 }),
            "Equal To",
            500,
            false,
            true,
        ),
        ("Any Value", json!({}), "Greater Than", 500, false, true),
        (
            "All Values",
            json!({ "timeValueInMinutes": 1 }),
            "Less Than",
            500,
            true,
            false,
        ),
        (
            "Count",
            json!({ "countFilterType": "Greater Than Or Equal To", "countValue": 1 }),
            "Greater Than",
            50,
            true,
            true,
        ),
        (
            "Count",
            json!({ "countFilterType": "Greater Than Or Equal To", "countValue": 2 }),
            "Greater Than",
            50,
            false,
            true,
        ),
    ];
    let kinds = [
        ("API", "Response Time (in ms)"),
        ("Server", "Disk Usage (in %)"),
    ];
    for clickhouse in [clickhouse.clone(), clickhouse.writing_behind()] {
        let (evaluator, store) =
            build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
        let evaluator = evaluator.with_clickhouse(clickhouse.clone());
        let mut monitors = Vec::new();
        for (monitor_type, check_on) in kinds {
            for (kind, options, filter_type, value, first, both) in &windows {
                let mut over_time =
                    json!({ "timeValueInMinutes": 5, "evaluateOverTimeType": kind });
                for (name, option) in options.as_object().into_iter().flatten() {
                    over_time[name] = option.clone();
                }
                let filter = json!([{
                    "checkOn": check_on, "filterType": filter_type, "value": value,
                    "serverMonitorOptions": { "diskPath": "/data" },
                    "evaluateOverTime": true, "evaluateOverTimeOptions": over_time,
                }]);
                let steps = single_criteria_steps("step", "window", &seeded, filter, None);
                let monitor =
                    seed_monitor(&pool, &store, &seeded, monitor_type, steps, None, true).await?;
                let probe =
                    seed_probe_row(&pool, seeded.project_id, "Probe", "connected", false).await?;
                attach_probe(&pool, seeded.project_id, monitor, probe, true).await?;
                let case = format!("{monitor_type}: {kind} {options} {filter_type} {value}");
                monitors.push((monitor, probe, monitor_type, case, *first, *both));
            }
        }

        let start = Utc::now() - ChronoDuration::seconds(50);
        for (after, measured) in [(0, 100), (50, 900)] {
            let now = start + ChronoDuration::seconds(after);
            for (monitor, probe, monitor_type, case, first, both) in &monitors {
                if *monitor_type == "Server" {
                    let report = json!({
                        "monitorId": monitor, "hostname": "db-1", "requestReceivedAt": now,
                        "basicInfrastructureMetrics": { "diskMetrics": [
                            { "diskPath": "/", "percentUsed": 3 },
                            { "diskPath": "/data", "percentUsed": measured },
                        ] },
                    });
                    evaluator
                        .evaluate_server_monitor(&report, None, now)
                        .await?;
                } else {
                    let check = json!({
                        "monitorId": monitor, "probeId": probe, "monitorStepId": "step",
                        "isOnline": true, "responseTimeInMs": measured,
                    });
                    evaluator.evaluate_probe_response(&check, now).await?;
                }
                let is_met = if after == 0 { *first } else { *both };
                let status = if is_met {
                    seeded.offline_status_id
                } else {
                    seeded.online_status_id
                };
                assert_eq!(
                    current_status(&store, *monitor).await?,
                    status.to_string(),
                    "{case}, after {after} seconds"
                );
            }
            // The first check is in the database before the second one comes.
            let is_written = async {
                while clickhouse.bytes_behind() > 0 {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(30), is_written).await?;
        }
    }
    Ok(())
}

/// The errors in the server's log.
#[derive(Debug, Default, Clone)]
struct ErrorLog(Arc<Mutex<Vec<String>>>);

impl tracing::Subscriber for ErrorLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() == Level::ERROR
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = String::new();
        event.record(&mut |field: &Field, value: &dyn Debug| {
            let _ = write!(line, "{field}={value:?} ");
        });
        self.0.lock().push(line);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

#[tokio::test]
async fn a_check_that_is_given_up_is_in_the_logs_of_its_monitor_and_of_the_server() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let errors = ErrorLog::default();
    let _log = tracing::subscriber::set_default(errors.clone());
    let seeded = seed_project_fixture(&pool).await?;
    let project = seeded.project_id;
    let locks = Arc::new(LocalCacheBackend::new(100));
    let (evaluator, store) = build_evaluator_and_store(&pool, locks.clone())?;
    let log = RecordingLogWriter::default();
    let evaluator = evaluator.with_monitor_log_writer(Arc::new(log.clone()));
    let secrets = KeySecrets::new("given-up", None);
    let keys = MonitorKeys::new(pool.clone(), secrets.clone());
    let gate = SecretGate::new(pool.clone(), secrets, None);
    let jobs: [Arc<dyn IngestJob>; 5] = [
        Arc::new(ProbeCheckJob::new(evaluator.clone())),
        Arc::new(ServerMonitorIngestJob::new(evaluator.clone(), keys.clone())),
        Arc::new(IncomingEmailIngestJob::new(evaluator.clone(), keys.clone())),
        Arc::new(IncomingRequestJob::new(evaluator.clone(), keys, gate)),
        Arc::new(MonitorSweepEvaluationJob::new(evaluator)),
    ];
    let [probes, servers, emails, requests, sweeps] = [0, 1, 2, 3, 4].map(|at| jobs[at].job_name());
    let runtime = worker(&pool, Arc::clone(&jobs[0]))
        .await
        .map_err(|error| error.to_string())?;
    register(&runtime, &jobs[1..]);

    let key = Uuid::new_v4().to_string();
    let probe = seed_probe_row(&pool, project, "Probe", "connected", false).await?;
    let mut given_up = Vec::new();
    for (monitor_type, job_name) in [
        ("API", probes),
        ("Server", servers),
        ("Incoming Email", emails),
        ("Incoming Email", emails),
        (INCOMING_REQUEST, requests),
        (INCOMING_REQUEST, sweeps),
    ] {
        let steps = single_criteria_steps("step", "any", &seeded, json!([]), None);
        let monitor = seed_monitor(&pool, &store, &seeded, monitor_type, steps, None, true).await?;
        // Of two monitors with a key of the same kind, the first has it, and the second email
        // monitor an address of its own.
        let is_first = !given_up
            .iter()
            .any(|(_, _, of_type)| *of_type == monitor_type);
        let (column, value) = match monitor_type {
            "Server" => ("serverMonitorSecretKey", key.as_str()),
            "Incoming Email" if is_first => ("incomingEmailSecretKey", key.as_str()),
            "Incoming Email" => ("incomingEmailCustomLocalPart", "backups"),
            _ if is_first => ("incomingRequestSecretKey", key.as_str()),
            _ => ("description", "Swept"),
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "Monitor" SET "{column}" = $2 WHERE "_id" = $1"#
        )))
        .bind(monitor)
        .bind(value)
        .execute(&pool)
        .await?;
        attach_probe(&pool, project, monitor, probe, true).await?;

        let data = match (job_name, is_first) {
            (name, _) if name == probes => json!({
                "probeId": probe,
                "probeMonitorResponse": { "monitorId": monitor, "isOnline": false },
            }),
            (name, _) if name == sweeps => json!({
                "kind": "incoming-request", "monitorId": monitor, "projectId": project,
            }),
            (name, false) if name == emails => json!({
                "customLocalPart": "backups", "emailSubject": "Backup failed",
            }),
            _ => json!({
                "secretKey": key, "emailSubject": "Backup failed", "requestHeaders": {},
                "requestBody": "failed", "requestMethod": "POST", "presentedSecretHashes": [],
                "serverMonitorResponse": { "hostname": "db-1" },
            }),
        };
        // Another evaluation of the monitor holds it for longer than the check waits.
        let ten_minutes = Duration::from_secs(600);
        let held = locks
            .acquire(&evaluation_lock_key(monitor), ten_minutes)
            .await?;
        assert!(held.is_some());
        let mut job = ingest_job(job_name, data);
        job.max_attempts = 1;
        let id = PgJobQueue::new(pool.clone()).enqueue(&job).await?;
        given_up.push((monitor, id.ok_or("a queued job")?, monitor_type));
    }

    let runtime = Arc::new(runtime);
    let mut running = JoinSet::new();
    for _ in &given_up {
        let runtime = Arc::clone(&runtime);
        running.spawn(async move { runtime.process_next_job(QUEUE).await });
    }
    while let Some(ran) = running.join_next().await {
        let ran = ran??;
        let is_given_up = matches!(
            &ran,
            Some(JobProcessOutcome::OneOff {
                succeeded: false,
                nack: Some(NackOutcome::DeadLettered),
                ..
            })
        );
        assert!(is_given_up, "{ran:?}");
    }

    let rows = log.rows.lock().clone();
    // The queue says of each job that it failed, and not of which monitor it was.
    let mut errors = errors.0.lock().clone();
    errors.retain(|error| error.contains("a check could not be evaluated and was given up"));
    assert_eq!(
        (rows.len(), errors.len()),
        (given_up.len(), given_up.len()),
        "{errors:?}"
    );
    for (monitor, job, monitor_type) in given_up {
        assert_eq!(job_state(&pool, job).await?, ("dead_letter".to_string(), 1));
        let row = rows.iter().find(|row| row["monitorId"] == json!(monitor));
        let row = row.ok_or_else(|| format!("nothing in the log of the {monitor_type} monitor"))?;
        let body: Value = serde_json::from_str(row["logBody"].as_str().ok_or("a body")?)?;
        assert_eq!(body["monitorSummary"]["monitorType"], json!(monitor_type));
        let event = &body["evaluationSummary"]["events"][0];
        assert_eq!(
            (event["type"].as_str(), event["title"].as_str()),
            (
                Some("not-evaluated"),
                Some("Not evaluated: OneUptime failed to evaluate this check")
            )
        );
        let monitor = monitor.to_string();
        let said = errors.iter().find(|error| error.contains(&monitor));
        assert!(
            said.is_some_and(|error| error.contains("another evaluation of the monitor holds it")),
            "{errors:?}"
        );
    }
    Ok(())
}
