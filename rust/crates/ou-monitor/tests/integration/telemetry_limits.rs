//! What one monitor may take of what all projects share: ClickHouse, which reads the telemetry of
//! all of them, and the memory of the server that judges it. A monitor that was saved before there
//! was such a limit, and is over it, judges nothing, and its log says what to change.

use crate::anomalies::Project;
use crate::checks_at_once::{clickhouse_that_notes, clickhouse_that_says};
use crate::complete_monitoring::{
    build_evaluator_and_store, seed_monitor, seed_project_fixture, single_criteria_steps, worker_of,
};
use crate::wave3_monitor_turn2::RecordingLogWriter;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::testing::fresh_pool;
use ou_jobs::PgJobQueue;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::{Evaluation, EvaluationError};
use ou_monitor::infra_scoping::MAX_METRIC_QUERY_ROWS;
use ou_monitor::telemetry_monitor::{
    telemetry_evaluation_job, CheckMemory, TelemetryMonitorEvaluator, TELEMETRY_EVALUATION_QUEUE,
};
use ou_testkit::TestPgDatabase;
use ou_workers::JobProcessOutcome;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// The step of a metric monitor with so many queries and formulas.
fn metrics(queries: usize, formulas: usize) -> Value {
    let query = |place: usize| {
        json!({
            "metricAliasData": { "metricVariable": format!("q{place}") },
            "metricQueryData": {
                "filterData": { "metricName": "disk.free", "aggegationType": "Avg" },
                "groupByAttributeKeys": ["disk"],
            },
        })
    };
    let formula = |place: usize| {
        json!({
            "metricAliasData": { "metricVariable": format!("f{place}") },
            "metricFormulaData": { "metricFormula": "$q0 * 2" },
        })
    };
    json!({
        "rollingTime": "Past 5 Minutes",
        "metricViewConfig": {
            "queryConfigs": (0..queries).map(query).collect::<Vec<_>>(),
            "formulaConfigs": (0..formulas).map(formula).collect::<Vec<_>>(),
        },
    })
}

/// What the log of `monitor` says of a check of `telemetry` that judged nothing.
async fn why_not_judged(
    project: &Project,
    telemetry: &TelemetryMonitorEvaluator,
    monitor: Uuid,
) -> Result<String, TestError> {
    let at = Utc::now();
    let judged = telemetry.evaluate_monitor(monitor, at).await?;
    assert_eq!(judged.incidents_opened.len(), 0);
    let said = project.events_of_check(monitor, at).await?;
    assert_eq!(said[0]["type"], "not-evaluated", "{said:?}");
    Ok(said[0]["message"].as_str().ok_or("a message")?.to_string())
}

/// Nothing is asked of ClickHouse for it: this one has no table but that of the log.
#[tokio::test]
async fn a_stored_monitor_that_asks_for_too_much_says_so() -> TestResult {
    let Some(project) = Project::with_tables(&["MonitorLogV4"]).await? else {
        return Ok(());
    };
    let long = "x".repeat(2_001);
    let too_long = "A monitor can look for a text of at most 2000 characters, and this one looks \
                    for one of 2001. Look for a shorter part of it.";
    let filters: Map<String, Value> = (0..51)
        .map(|place| (format!("attribute.{place}"), json!("x")))
        .collect();
    for (monitor_type, settings, why) in [
        (
            monitor_type::LOGS,
            ("logMonitor", json!({ "body": long })),
            too_long,
        ),
        (
            monitor_type::TRACES,
            ("traceMonitor", json!({ "spanName": long })),
            too_long,
        ),
        (
            monitor_type::EXCEPTIONS,
            ("exceptionMonitor", json!({ "message": long })),
            too_long,
        ),
        (
            monitor_type::PROFILES,
            ("profileMonitor", json!({ "functionName": long })),
            too_long,
        ),
        (
            monitor_type::SECURITY_EVENTS,
            ("securityEventsMonitor", json!({ "messageContains": long })),
            too_long,
        ),
        (
            monitor_type::LOGS,
            ("logMonitor", json!({ "attributes": filters })),
            "A query of a monitor can have at most 50 filters on attributes, and this one has 51. \
             Use fewer, or split the checks across more monitors.",
        ),
        (
            monitor_type::METRICS,
            ("metricMonitor", metrics(51, 0)),
            "A step of a monitor can have at most 50 queries, and this one has 51. Split the \
             checks across more monitors.",
        ),
        (
            monitor_type::KUBERNETES,
            ("kubernetesMonitor", metrics(1, 51)),
            "A step of a monitor can have at most 50 formulas, and this one has 51. Split the \
             checks across more monitors.",
        ),
    ] {
        let condition = json!({ "checkOn": "Log Count", "filterType": "Equal To", "value": 0 });
        let monitor = project.monitor(monitor_type, settings, condition).await?;
        let said = why_not_judged(&project, &project.telemetry, monitor).await?;
        let what_to_do = "Until that is corrected, this monitor opens and resolves nothing.";
        assert_eq!(said, format!("{why} {what_to_do}"), "{monitor_type}");
    }
    Ok(())
}

/// Each query and each formula of a step has its data points in memory until the check is judged.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_check_that_finds_more_than_one_can_hold_says_so() -> TestResult {
    let tables = ["MetricItemV3", "MonitorLogV4"];
    let Some(project) = Project::with_tables(&tables).await? else {
        return Ok(());
    };
    let insert = format!(
        "INSERT INTO MetricItemV3 (_id, createdAt, projectId, primaryEntityId, primaryEntityType, \
         retentionDate, time, name, metricPointType, value, attributes) \
         SELECT toString(generateUUIDv4()), now(), '{}', '{}', 'Service', now() + INTERVAL 30 DAY, \
         now() - INTERVAL 2 MINUTE, 'disk.free', 'Gauge', 1, map('disk', toString(number)) \
         FROM numbers(4000)",
        project.seeded.project_id,
        Uuid::new_v4(),
    );
    project.clickhouse.execute(&insert).await?;
    let memory = CheckMemory::of_megabytes(24, 64);
    let telemetry = project.telemetry.clone().with_memory(memory);
    let monitor_with = async |queries, formulas| {
        let settings = ("metricMonitor", metrics(queries, formulas));
        let condition = json!({
            "checkOn": "Metric Value", "filterType": "Equal To", "value": 1,
            "metricMonitorOptions": { "metricAlias": "q0" },
        });
        project
            .monitor(monitor_type::METRICS, settings, condition)
            .await
    };

    // As many as fit are judged as ever.
    let fits = monitor_with(1, 0).await?;
    let judged = telemetry.evaluate_monitor(fits, project.now).await?;
    assert!(!judged.incidents_opened.is_empty());

    for (queries, formulas) in [(50, 0), (1, 50)] {
        let monitor = monitor_with(queries, formulas).await?;
        ou_testkit::forget_most_memory()?;
        let before = ou_testkit::most_memory_kb()?;
        let said = why_not_judged(&project, &telemetry, monitor).await?;
        let grown = ou_testkit::most_memory_kb()? - before;
        assert!(
            grown < 60_000,
            "{queries} queries, {formulas} formulas: {grown} kB"
        );
        let why = "The queries of this monitor found more than one check can hold: ";
        assert!(said.starts_with(why), "{said}");
    }
    Ok(())
}

/// What the log says of a check of a monitor that asks `clickhouse`.
async fn logged(
    clickhouse: ClickHouseClient,
    longest_read: Duration,
    (monitor_type, settings): (&str, (&str, Value)),
    condition: Value,
) -> Result<Option<Value>, TestError> {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    let seeded = seed_project_fixture(&pool).await?;
    let lock = Arc::new(LocalCacheBackend::new(100));
    let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
    let log = RecordingLogWriter::default();
    let evaluator = evaluator.with_monitor_log_writer(Arc::new(log.clone()));
    let telemetry = TelemetryMonitorEvaluator::new(pool.clone(), clickhouse, evaluator)
        .with_longest_read(longest_read);
    let steps = single_criteria_steps("step", "none", &seeded, json!([condition]), Some(settings));
    let monitor = seed_monitor(&pool, &store, &seeded, monitor_type, steps, None, true).await?;

    let judged = telemetry.evaluate_monitor(monitor, Utc::now());
    let judged = tokio::time::timeout(Duration::from_secs(50), judged).await??;
    assert_eq!(judged.incidents_opened.len(), 0);
    let rows = log.rows.lock().clone();
    let body = rows[0]["logBody"].as_str().ok_or("a log")?;
    Ok(Some(serde_json::from_str(body)?))
}

/// The job of a check is cut off after five minutes, and can say nothing of it then.
#[tokio::test]
async fn a_check_that_reads_for_too_long_says_so() -> TestResult {
    let never_answers = clickhouse_that_says(Duration::from_secs(300), "200 OK", "").await?;
    let of_logs = (monitor_type::LOGS, ("logMonitor", json!({ "body": "x" })));
    let condition = json!({ "checkOn": "Log Count", "filterType": "Equal To", "value": 0 });
    let second = Duration::from_secs(1);
    let Some(said) = logged(never_answers, second, of_logs, condition).await? else {
        return Ok(());
    };
    assert_eq!(
        said["evaluationSummary"]["events"][0]["message"],
        "The queries of this monitor took longer than 1 seconds together. Shorten the time range, add filters, or split them across more monitors. Until that is corrected, this monitor opens and resolves nothing."
    );
    Ok(())
}

/// A query reads its newest rows, and no more than so many: a criteria that looks at the whole
/// window has to know that there are others.
#[tokio::test]
async fn a_read_cut_at_its_row_limit_says_from_when_on_it_is_whole() -> TestResult {
    let newest = Utc::now().timestamp_millis() - 60_000;
    for is_cut in [false, true] {
        let count = i64::try_from(MAX_METRIC_QUERY_ROWS)? - i64::from(!is_cut);
        // Only the two newest have a value.
        let rows = (0..count).map(|place| {
            let value = if place < 2 {
                place.to_string()
            } else {
                "null".to_string()
            };
            format!(
                "{{\"bucketMs\":\"{}\",\"aggVal\":{value}}}\n",
                newest - place
            )
        });
        let rows = rows.collect::<String>().leak();
        let clickhouse = clickhouse_that_says(Duration::from_millis(50), "200 OK", rows).await?;
        let of_disks = (monitor_type::METRICS, ("metricMonitor", metrics(1, 0)));
        let condition = json!({
            "checkOn": "Metric Value", "filterType": "Greater Than", "value": 9,
            "metricMonitorOptions": { "metricAlias": "q0" },
        });
        let minute = Duration::from_secs(60);
        let Some(check) = logged(clickhouse, minute, of_disks, condition).await? else {
            return Ok(());
        };
        let points = check["metricResult"][0]["data"].as_array();
        let values: Vec<_> = points
            .into_iter()
            .flatten()
            .map(|point| &point["value"])
            .collect();
        assert_eq!(values, [1.0, 0.0], "the oldest first");
        let oldest = DateTime::from_timestamp_millis(newest - count + 1).filter(|_| is_cut);
        let whole_from = check["dataCompleteFrom"].as_str();
        assert_eq!(whole_from, oldest.map(|at| at.to_rfc3339()).as_deref());
    }
    Ok(())
}

/// ClickHouse goes on with a query that nobody waits for any more, unless it was told how long
/// the query may take.
#[tokio::test]
async fn every_read_of_a_check_says_how_long_it_may_take() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let lock = Arc::new(LocalCacheBackend::new(100));
    let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
    let pause = Duration::from_millis(50);
    let (clickhouse, sent) = clickhouse_that_notes(pause, "200 OK", "").await?;
    let evaluator = evaluator.with_clickhouse(clickhouse.clone());
    let telemetry = TelemetryMonitorEvaluator::new(pool.clone(), clickhouse, evaluator);
    for (monitor_type, settings, condition) in [
        (
            monitor_type::LOGS,
            (
                "logMonitor",
                json!({ "body": "x", "lastXSecondsOfLogs": 300 }),
            ),
            json!({ "checkOn": "Log Count", "filterType": "Anomalous" }),
        ),
        (
            monitor_type::TRACES,
            (
                "traceMonitor",
                json!({ "spanName": "x", "groupByAttributes": ["host"] }),
            ),
            json!({ "checkOn": "Span Count", "filterType": "Equal To", "value": 0 }),
        ),
        (
            monitor_type::EXCEPTIONS,
            ("exceptionMonitor", json!({ "message": "x" })),
            json!({ "checkOn": "Exception Count", "filterType": "Equal To", "value": 0 }),
        ),
        (
            monitor_type::PROFILES,
            ("profileMonitor", json!({ "functionName": "x" })),
            json!({ "checkOn": "Profile Count", "filterType": "Equal To", "value": 0 }),
        ),
        (
            monitor_type::SECURITY_EVENTS,
            ("securityEventsMonitor", json!({ "messageContains": "x" })),
            json!({ "checkOn": "Security Event Count", "filterType": "Equal To", "value": 0 }),
        ),
        (
            monitor_type::METRICS,
            ("metricMonitor", metrics(2, 1)),
            json!({
                "checkOn": "Metric Value", "filterType": "Anomalous",
                "metricMonitorOptions": { "metricAlias": "q0", "anomalyDetection": { "windowDays": 14 } },
            }),
        ),
    ] {
        let steps =
            single_criteria_steps("step", "any", &seeded, json!([condition]), Some(settings));
        let monitor = seed_monitor(&pool, &store, &seeded, monitor_type, steps, None, true).await?;
        let before = sent.lock().len();
        telemetry.evaluate_monitor(monitor, Utc::now()).await?;
        let requests = sent.lock().split_off(before);
        let reads: Vec<&String> = requests
            .iter()
            .filter(|request| request.contains("SELECT"))
            .collect();
        assert!(!reads.is_empty(), "{monitor_type} read nothing");
        for read in reads {
            assert!(
                read.contains("max_execution_time"),
                "{monitor_type}: {read}"
            );
        }
    }
    Ok(())
}

/// A ClickHouse with the rows of these metrics, each after a while, and the ones it was asked for.
async fn clickhouse_with(
    metrics: Vec<(&'static str, Duration, String)>,
) -> Result<(ClickHouseClient, Arc<Mutex<Vec<&'static str>>>), TestError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let (metrics, asked) = (Arc::new(metrics), Arc::new(Mutex::new(Vec::new())));
    let notes = Arc::clone(&asked);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let (metrics, notes) = (Arc::clone(&metrics), Arc::clone(&notes));
            tokio::spawn(async move {
                let mut received = Vec::new();
                let mut chunk = [0_u8; 16 * 1024];
                let idle = Duration::from_millis(50);
                while let Ok(Ok(length @ 1..)) =
                    tokio::time::timeout(idle, socket.read(&mut chunk)).await
                {
                    received.extend_from_slice(&chunk[..length]);
                }
                let received = String::from_utf8_lossy(&received);
                let asked_for =
                    |(name, ..): &&(&str, _, _)| received.contains(&format!("'{name}'"));
                let mut rows = "";
                if let Some((name, pause, of_metric)) = metrics.iter().find(asked_for) {
                    notes.lock().push(*name);
                    tokio::time::sleep(*pause).await;
                    rows = of_metric;
                }
                let length = rows.len();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(rows.as_bytes()).await;
            });
        }
    });
    Ok((ClickHouseClient::new(ClickHouseConfig::new(url))?, asked))
}

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;

/// The rows of a metric of so many disks at so many times, the newest first, with what it is for
/// a disk so many times ago.
fn rows_of(
    disks: usize,
    (times, apart_ms): (usize, i64),
    value: impl Fn(usize, usize) -> f64,
) -> String {
    let newest = Utc::now().timestamp_millis() / apart_ms * apart_ms;
    let mut rows = String::new();
    for ago in 0..times {
        let at = newest - i64::try_from(ago).unwrap_or_default() * apart_ms;
        for disk in 0..disks {
            let mount = ["/", "/boot/efi", "/var/lib/docker", "/data"][disk % 4];
            let (host, value) = (disk / 4, value(disk, ago));
            let _ = writeln!(
                rows,
                "{{\"bucketMs\":\"{at}\",\"aggVal\":{value},\"g_0\":\"ip-10-0-0-{host}.eu-west-1.compute.internal\",\"g_1\":\"{mount}\"}}"
            );
        }
    }
    rows
}

/// The step of a monitor over these metrics of each disk, and these formulas.
fn of_disks(metrics: &[&str], formulas: &[&str], window: &str) -> Value {
    let query = |(place, name): (usize, &&str)| {
        json!({
            "metricAliasData": { "metricVariable": format!("q{place}") },
            "metricQueryData": {
                "filterData": { "metricName": name, "aggegationType": "Avg" },
                "groupByAttributeKeys": ["resource.host.name", "mountpoint"],
            },
        })
    };
    let formula = |(place, formula): (usize, &&str)| {
        json!({
            "metricAliasData": { "metricVariable": format!("f{place}") },
            "metricFormulaData": { "metricFormula": formula },
        })
    };
    json!({
        "rollingTime": window,
        "metricViewConfig": {
            "queryConfigs": metrics.iter().enumerate().map(query).collect::<Vec<_>>(),
            "formulaConfigs": formulas.iter().enumerate().map(formula).collect::<Vec<_>>(),
        },
    })
}

/// A condition that none of these metrics meets.
fn never_met() -> Value {
    json!([{
        "checkOn": "Metric Value", "filterType": "Greater Than", "value": 99,
        "metricMonitorOptions": { "metricAlias": "q0" },
    }])
}

/// A monitor of a project that finds much at once and then waits for ClickHouse for minutes, and
/// one of another project.
struct Neighbours {
    _db: TestPgDatabase,
    pool: PgPool,
    telemetry: TelemetryMonitorEvaluator,
    greedy: Uuid,
    /// The other one and its project.
    ordinary: (Uuid, Uuid),
    log: RecordingLogWriter,
    asked: Arc<Mutex<Vec<&'static str>>>,
}

/// What the disks of both are at.
fn of_each(disk: usize, _ago: usize) -> f64 {
    40.0 + (disk % 20) as f64
}

impl Neighbours {
    async fn move_in() -> Result<Option<Self>, TestError> {
        Self::move_in_with(rows_of(2_000, (3, MINUTE_MS), of_each)).await
    }

    /// They, where the query of the other one reads `rows`.
    async fn move_in_with(rows: String) -> Result<Option<Self>, TestError> {
        let Some((db, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let (clickhouse, asked) = clickhouse_with(vec![
            (
                "disk.used",
                Duration::ZERO,
                rows_of(500, (180, MINUTE_MS), of_each),
            ),
            ("slow", Duration::from_secs(300), String::new()),
            ("disk.free", Duration::ZERO, rows),
        ])
        .await?;
        let cache = Arc::new(LocalCacheBackend::new(100));
        let (evaluator, store) = build_evaluator_and_store(&pool, Arc::clone(&cache) as _)?;
        let log = RecordingLogWriter::default();
        let evaluator = evaluator.with_monitor_log_writer(Arc::new(log.clone()));
        let evaluator = evaluator.with_cache(cache);
        let telemetry = TelemetryMonitorEvaluator::new(pool.clone(), clickhouse, evaluator);
        let mut monitors = Vec::new();
        for metrics in [vec!["disk.used", "slow"], vec!["disk.free"]] {
            let seeded = seed_project_fixture(&pool).await?;
            let config = ("metricMonitor", of_disks(&metrics, &[], "Past 3 Hours"));
            let steps = single_criteria_steps("step", "full", &seeded, never_met(), Some(config));
            let of_type = monitor_type::METRICS;
            let monitor = seed_monitor(&pool, &store, &seeded, of_type, steps, None, true).await?;
            monitors.push((seeded.project_id, monitor));
        }
        Ok(Some(Self {
            _db: db,
            pool,
            telemetry,
            greedy: monitors[0].1,
            ordinary: monitors[1],
            log,
            asked,
        }))
    }

    /// The check of the greedy one, once it has found what it finds and waits. All checks hold
    /// what they find in `memory`.
    async fn greedy_check(
        &self,
        memory: CheckMemory,
    ) -> Result<JoinHandle<Result<Evaluation, EvaluationError>>, TestError> {
        self.asked.lock().clear();
        let telemetry = self.telemetry.clone().with_memory(memory);
        let greedy = self.greedy;
        let check =
            tokio::spawn(async move { telemetry.evaluate_monitor(greedy, Utc::now()).await });
        self.until_asked_for("slow").await?;
        Ok(check)
    }

    /// Waits until ClickHouse was asked for this metric.
    async fn until_asked_for(&self, metric: &str) -> TestResult {
        let is_asked = async {
            while !self.asked.lock().contains(&metric) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        Ok(tokio::time::timeout(Duration::from_secs(30), is_asked).await?)
    }

    /// What becomes of a check of the other one that was due so many seconds ago.
    async fn ordinary_check(
        &self,
        telemetry: TelemetryMonitorEvaluator,
        due_secs_ago: i64,
    ) -> Result<Option<JobProcessOutcome>, TestError> {
        let worker = worker_of(Arc::new(telemetry)).await?;
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.pool)
            .await?;
        let due_at = Utc::now() - ChronoDuration::seconds(due_secs_ago);
        let job = telemetry_evaluation_job(self.ordinary, due_at);
        PgJobQueue::new(self.pool.clone()).enqueue(&job).await?;
        Ok(worker.process_next_job(TELEMETRY_EVALUATION_QUEUE).await?)
    }
}

fn is_judged(outcome: Option<&JobProcessOutcome>) -> bool {
    let judged = |outcome: &JobProcessOutcome| {
        matches!(
            outcome,
            JobProcessOutcome::OneOff {
                succeeded: true,
                ..
            }
        )
    };
    outcome.is_some_and(judged)
}

/// The checks of all projects share the memory for what they find. One that finds much at once
/// and then waits for ClickHouse has it for minutes: what the others need is left to them, also
/// where it is little.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_check_that_holds_much_does_not_hold_up_those_of_other_projects() -> TestResult {
    let Some(both) = Neighbours::move_in().await? else {
        return Ok(());
    };
    for memory in [CheckMemory::default(), CheckMemory::of_megabytes(64, 8)] {
        let holds_much = both.greedy_check(memory).await?;
        let telemetry = both.telemetry.clone().with_memory(memory);
        // A check waits for what was sent until it was due for 20 seconds.
        let judged = both.ordinary_check(telemetry, 30).await?;
        assert!(is_judged(judged.as_ref()), "{memory:?}: {judged:?}");
        assert!(!holds_much.is_finished());
        holds_much.abort();
    }
    Ok(())
}

/// A check that finds no memory has not judged its monitor, but there is nothing to change about
/// the monitor either. Its log says what it waits for when that takes more than a minute.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_check_that_waits_for_memory_says_so_after_a_minute() -> TestResult {
    let Some(both) = Neighbours::move_in().await? else {
        return Ok(());
    };
    // There is room for one check that finds more than a little.
    let memory = CheckMemory::of_megabytes(64, 0);
    let holds_all = both.greedy_check(memory).await?;
    // Its time is up while it waits.
    let telemetry = both.telemetry.clone().with_memory(memory);
    let telemetry = telemetry.with_longest_read(Duration::from_secs(5));
    let mut said = Vec::new();
    for due_secs_ago in [30, 90] {
        let waits = both.ordinary_check(telemetry.clone(), due_secs_ago).await?;
        let is_put_back = matches!(waits, Some(JobProcessOutcome::WaitsItsTurn { .. }));
        assert!(is_put_back, "{waits:?}");
        said.push(both.log.rows.lock().len());
    }
    assert_eq!(said, [0, 1]);
    // The same check says so once, however often it is tried again.
    sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = now() - INTERVAL '1 second'"#)
        .execute(&both.pool)
        .await?;
    let worker = worker_of(Arc::new(telemetry.clone())).await?;
    let waits = worker.process_next_job(TELEMETRY_EVALUATION_QUEUE).await?;
    assert!(matches!(
        waits,
        Some(JobProcessOutcome::WaitsItsTurn { .. })
    ));
    let rows = both.log.rows.lock().clone();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["monitorId"], json!(both.ordinary.1));
    let body: Value = serde_json::from_str(rows[0]["logBody"].as_str().ok_or("a log")?)?;
    let event = &body["evaluationSummary"]["events"][0];
    assert_eq!(event["type"], "not-evaluated");
    assert_eq!(
        event["title"],
        "Not evaluated yet: this check waits for memory"
    );

    holds_all.abort();
    let _ = holds_all.await;
    let judged = both.ordinary_check(both.telemetry.clone().with_memory(memory), 90);
    let judged = judged.await?;
    assert!(is_judged(judged.as_ref()), "{judged:?}");
    Ok(())
}

/// The time of a query goes on while its check waits for memory with the answer half read. What
/// ends it then says nothing of the monitor, and uses none of the tries of the check.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_query_that_ends_after_its_check_waited_for_memory_is_asked_again() -> TestResult {
    let mut rows = rows_of(4_000, (2, MINUTE_MS), of_each);
    rows.push_str("{\"exception\":\"Code: 159. DB::Exception: Timeout exceeded\"}\n");
    let Some(both) = Neighbours::move_in_with(rows).await? else {
        return Ok(());
    };
    let memory = CheckMemory::of_megabytes(64, 0);
    let holds_all = both.greedy_check(memory).await?;
    let telemetry = both.telemetry.clone().with_memory(memory);
    let gives_back = async {
        let is_asked = both.until_asked_for("disk.free").await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        holds_all.abort();
        is_asked
    };
    let (waited, is_asked) = tokio::join!(both.ordinary_check(telemetry.clone(), 30), gives_back);
    is_asked?;
    let waited = waited?;
    let is_put_back = matches!(waited, Some(JobProcessOutcome::WaitsItsTurn { .. }));
    assert!(is_put_back, "{waited:?}");

    // The same answer without a wait is an error of the query.
    let failed = both.ordinary_check(telemetry, 30).await?;
    let is_failed = matches!(
        failed,
        Some(JobProcessOutcome::OneOff {
            succeeded: false,
            ..
        })
    );
    assert!(is_failed, "{failed:?}");
    Ok(())
}

/// Nobody reads the log of a monitor that is quiet. Its owners are told after an hour, once, and
/// again when it starts anew.
#[tokio::test]
async fn owners_are_told_once_of_a_monitor_that_is_over_a_limit_for_an_hour() -> TestResult {
    let Some(both) = Neighbours::move_in().await? else {
        return Ok(());
    };
    let monitor = both.ordinary.1;
    let started_at = Utc::now();
    // What a check of a minute queues for the owners, who are told of it at once.
    let told_at = async |minute: i64, most_megabytes: usize| -> Result<Vec<Value>, TestError> {
        let at = started_at + ChronoDuration::minutes(minute);
        let memory = CheckMemory::of_megabytes(most_megabytes, 16);
        let telemetry = both.telemetry.clone().with_memory(memory);
        telemetry.evaluate_monitor(monitor, at).await?;
        let queued = sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' LIKE 'Monitor:Say%'
               RETURNING "payload""#,
        );
        Ok(queued.fetch_all(&both.pool).await?)
    };
    let (too_little, enough) = (1, 64);
    for minute in [0, 30, 59] {
        assert!(told_at(minute, too_little).await?.is_empty(), "{minute}");
    }
    let told = told_at(60, too_little).await?;
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["data"]["monitorId"], json!(monitor));
    let why = told[0]["data"]["why"].as_str().ok_or("a reason")?;
    let what_to_do = "Shorten the time range, add filters, group by fewer attributes, or split the queries across more monitors.";
    assert!(why.ends_with(what_to_do), "{why}");
    for minute in [61, 121, 181] {
        assert!(told_at(minute, too_little).await?.is_empty(), "{minute}");
    }

    assert!(told_at(182, enough).await?.is_empty());
    for minute in [183, 242] {
        assert!(told_at(minute, too_little).await?.is_empty(), "{minute}");
    }
    assert_eq!(told_at(243, too_little).await?, told);
    Ok(())
}

/// Each query reads up to 100,000 data points: a week of 145 servers with four disks each is that
/// many.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_formula_over_two_queries_of_as_many_rows_as_they_may_read_is_judged() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let week = (168, HOUR_MS);
    // Every disk is at 40% but one, which fills up by a third of a percent an hour.
    let used = |disk: usize, ago: usize| match disk {
        5 => 86.0 - ago as f64 * 0.33,
        _ => 40.0,
    };
    let (used, size) = (rows_of(580, week, used), rows_of(580, week, |_, _| 100.0));
    assert!((95_000..MAX_METRIC_QUERY_ROWS).contains(&used.lines().count()));
    let (clickhouse, _) = clickhouse_with(vec![
        ("disk.used", Duration::ZERO, used),
        ("disk.size", Duration::ZERO, size),
    ])
    .await?;
    let seeded = seed_project_fixture(&pool).await?;
    let lock = Arc::new(LocalCacheBackend::new(100));
    let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
    let log = RecordingLogWriter::default();
    let evaluator = evaluator.with_monitor_log_writer(Arc::new(log.clone()));
    let telemetry = TelemetryMonitorEvaluator::new(pool.clone(), clickhouse, evaluator);
    let config = of_disks(
        &["disk.used", "disk.size"],
        &["$q0 / $q1 * 100"],
        "Past 7 Days",
    );
    let condition = json!([{
        "checkOn": "Metric Value", "filterType": "Forecast Above", "value": 95,
        "metricMonitorOptions": { "metricAlias": "f0", "forecast": { "horizonInHours": 168 } },
    }]);
    let config = Some(("metricMonitor", config));
    let steps = single_criteria_steps("step", "full", &seeded, condition, config);
    let of_type = monitor_type::METRICS;
    let monitor = seed_monitor(&pool, &store, &seeded, of_type, steps, None, true).await?;

    ou_testkit::forget_most_memory()?;
    let before = ou_testkit::most_memory_kb()?;
    let judged = telemetry.evaluate_monitor(monitor, Utc::now()).await?;
    let grown = (ou_testkit::most_memory_kb()? - before) / 1024;
    let rows = log.rows.lock().clone();
    let said: Value = serde_json::from_str(rows[0]["logBody"].as_str().ok_or("a log")?)?;
    let said = &said["evaluationSummary"]["events"][0]["message"];
    assert_eq!(judged.incidents_opened.len(), 1, "{said}");
    // All of it as values of JSON takes more than a gigabyte.
    assert!(grown < 200, "{grown} MB");
    Ok(())
}
