//! Monitor reports run by the worker off the MonitorIngest queue ou-ingest
//! writes them to, against PostgreSQL: a probe's check held to the probe that
//! sent it and written without its URLs' secrets as Node's `ProcessProbeIngest`
//! does (pinned to `fixtures/node_url_in_text_and_senders.json`), applied to
//! its monitor, and completed, dropped or retried as Node's queue does.

use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, DomainError, InMemoryCoreStore, MonitorRecord, MonitorStore,
};
use ou_jobs::{NackOutcome, PgJobQueue};
use ou_monitor::criteria::stored_id;
use ou_monitor::evaluator::{
    refusals, CoreStatusWriter, EvaluationError, MonitorStatusWriter, PgMonitorEvaluator,
    StatusChange, StatusWrite,
};
use ou_monitor::ingest_jobs::{
    bind_result_to_sender, ingest_job, jobs, read_sender, register, IngestError, IngestJob,
    ProbeCheckJob, PROBE_REPORTS_ONLY_ITS_OWN_RESULTS_MESSAGE, PROBE_RESPONSE_NOT_FOUND_MESSAGE,
    QUEUE, REPORTING_PROBE_NOT_KNOWN_MESSAGE,
};
use ou_monitor::records::{MonitorRecords, RecordsError};
use ou_monitor::url_in_text::write_probe_response;
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, NoopBootMigrationHooks,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{JobProcessOutcome, PgQueueBackend, WorkerConfig, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const NODE_REPORTS: &str = include_str!("../fixtures/node_url_in_text_and_senders.json");
const NODE_VERDICTS: &str = include_str!("../fixtures/node_criteria_verdicts.json");
const NODE_MONITORS: &str = include_str!("../fixtures/node_claimed_monitors.json");

const PROJECT: &str = "6a0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c4";
const ONLINE: &str = "00000000-0000-4000-8000-000000000001";
const OFFLINE: &str = "00000000-0000-4000-8000-000000000002";

fn node_reports() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(NODE_REPORTS)?)
}

/// A value the fixture wrote for `undefined`.
fn as_given(value: &Value) -> Option<&Value> {
    (value != "__undefined__").then_some(value)
}

#[test]
fn writes_the_urls_in_a_check_as_node_does() -> TestResult {
    let reports = node_reports()?;
    let cases = reports["written"].as_array().ok_or("the written reports")?;
    assert_eq!(cases.len(), 18);
    for case in cases {
        let mut response = case["response"].clone();
        write_probe_response(&mut response);
        assert_eq!(response, case["written"], "{}", case["response"]);
    }
    // Not a report at all: left as it is.
    let mut text = json!("https://example.com/?key=1");
    write_probe_response(&mut text);
    assert_eq!(text, json!("https://example.com/?key=1"));
    Ok(())
}

#[test]
fn reads_the_probe_that_sent_a_report_as_node_does() -> TestResult {
    let reports = node_reports()?;
    let cases = reports["readSender"].as_array().ok_or("the senders")?;
    assert_eq!(cases.len(), 15);
    for case in cases {
        let read = read_sender(as_given(&case["value"]));
        match case.get("sender") {
            Some(sender) => assert_eq!(read.as_deref().ok(), sender.as_str(), "{case}"),
            None => assert_eq!(
                read,
                Err(IngestError::Dropped(
                    case["error"].as_str().ok_or("an error")?.to_string()
                )),
                "{case}"
            ),
        }
    }
    Ok(())
}

#[test]
fn holds_a_result_to_its_sender_as_node_does() -> TestResult {
    let reports = node_reports()?;
    let sender = read_sender(Some(&reports["sender"]))?;
    let cases = reports["bound"].as_array().ok_or("the bound results")?;
    assert_eq!(cases.len(), 12);
    for case in cases {
        let mut result = json!({ "monitorId": "m" });
        if let Some(probe_id) = as_given(&case["probeId"]) {
            result["probeId"] = probe_id.clone();
        }
        let bound = bind_result_to_sender(&mut result, &sender);
        match case.get("bound") {
            Some(node) => {
                assert_eq!(bound, Ok(()), "{case}");
                assert_eq!(result["monitorId"], node["monitorId"]);
                assert_eq!(
                    stored_id(result.get("probeId")),
                    stored_id(node.get("probeId")),
                    "{case}"
                );
            }
            None => assert_eq!(
                bound,
                Err(IngestError::Dropped(
                    case["error"].as_str().ok_or("an error")?.to_string()
                )),
                "{case}"
            ),
        }
    }
    // Not a result at all: nothing to hold.
    let mut text = json!("a result");
    assert_eq!(bind_result_to_sender(&mut text, &sender), Ok(()));
    assert_eq!(text, json!("a result"));
    Ok(())
}

/// What an error of the evaluation is to the job.
type Kind = fn(String) -> IngestError;

#[test]
fn evaluation_errors_are_dropped_or_retried_as_node_treats_them() {
    use IngestError::{Dropped, Passing, Retry};
    let not_judged = ou_monitor::criteria::NotJudged("why".to_string());
    let expected: [(EvaluationError, Kind); 8] = [
        (
            EvaluationError::Refused(refusals::MONITOR_NOT_FOUND),
            Dropped,
        ),
        (EvaluationError::NotJudged(not_judged), Dropped),
        (EvaluationError::Database(sqlx::Error::RowNotFound), Retry),
        (
            EvaluationError::Domain(DomainError::BadData("no".to_string())),
            Retry,
        ),
        // Node: the project's resolved state is read again on the next try,
        // and a monitor another evaluation holds is evaluated after it.
        (
            EvaluationError::Records(RecordsError::NoResolvedState),
            Retry,
        ),
        (EvaluationError::Locked("held".to_string()), Passing),
        // PostgreSQL is away for a moment (#17754).
        (
            EvaluationError::Database(sqlx::Error::PoolTimedOut),
            Passing,
        ),
        (
            EvaluationError::Domain(DomainError::Internal("no connection".to_string())),
            Passing,
        ),
    ];
    for (error, treated_as) in expected {
        let treated_as = treated_as(error.to_string());
        assert_eq!(IngestError::from(error), treated_as);
    }
}

fn node_monitor_steps() -> Result<Value, Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(NODE_MONITORS)?;
    Ok(cases
        .into_iter()
        .find(|case| case["name"] == "website-default")
        .ok_or("a fixture monitor")?["row"]["monitorSteps"]
        .clone())
}

fn node_check(response: &str, criteria: &str) -> Result<Value, Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(NODE_VERDICTS)?;
    Ok(cases
        .into_iter()
        .find(|case| {
            case["monitorType"] == "Website"
                && case["response"] == response
                && case["criteria"] == criteria
        })
        .ok_or("a fixture verdict")?)
}

fn uuid(id: &str) -> Uuid {
    Uuid::parse_str(id).unwrap_or_default()
}

/// A project with Node's statuses, a Website monitor with Node's default
/// steps, and `probes` probes assigned to it.
struct Seeded {
    monitor_id: Uuid,
    probes: Vec<Uuid>,
    steps: Value,
}

async fn seed(pool: &PgPool, probes: usize) -> Result<Seeded, Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Project', 'project')
           ON CONFLICT DO NOTHING"#,
    )
    .bind(uuid(PROJECT))
    .execute(pool)
    .await?;
    for (id, name, operational) in [(ONLINE, "Operational", true), (OFFLINE, "Offline", false)] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
               VALUES ($1, 1, $2, $3, $3, '#00ff00', 1, $4) ON CONFLICT DO NOTHING"#,
        )
        .bind(uuid(id))
        .bind(uuid(PROJECT))
        .bind(name)
        .bind(operational)
        .execute(pool)
        .await?;
    }
    let steps = node_monitor_steps()?;
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
             "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, $3, $3, 'Website', $4, $5)"#,
    )
    .bind(monitor_id)
    .bind(uuid(PROJECT))
    .bind(format!("monitor-{monitor_id}"))
    .bind(uuid(ONLINE))
    .bind(&steps)
    .execute(pool)
    .await?;
    let mut seeded = Seeded {
        monitor_id,
        probes: Vec::new(),
        steps,
    };
    for _ in 0..probes {
        let probe = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "key", "name", "slug", "probeVersion", "isGlobalProbe")
               VALUES ($1, 1, $2, $2, $2, '1.0.0', true)"#,
        )
        .bind(probe)
        .bind(format!("probe-{probe}"))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorProbe" ("version", "projectId", "probeId", "monitorId", "isEnabled")
               VALUES (1, $1, $2, $3, true)"#,
        )
        .bind(uuid(PROJECT))
        .bind(probe)
        .bind(monitor_id)
        .execute(pool)
        .await?;
        seeded.probes.push(probe);
    }
    Ok(seeded)
}

impl Seeded {
    /// Node's offline Website check, as a probe puts it on the wire, its
    /// failure naming the URL with a secret in its query.
    fn offline_check(&self) -> Result<Value, Box<dyn Error>> {
        let mut check =
            node_check("offline", "Check if Website monitor is offline")?["probeResponse"].clone();
        check["monitorId"] = json!(self.monitor_id.to_string());
        check["monitorStepId"] =
            self.steps["value"]["monitorStepsInstanceArray"][0]["value"]["id"].clone();
        check["failureCause"] =
            json!("Request failed to https://api.example.com/v1?key=abc123 after 3 attempts.");
        Ok(check)
    }
}

fn domain(monitor_id: Uuid) -> (Arc<InMemoryCoreStore>, Arc<CoreDomainState>, MonitorRecord) {
    let store = Arc::new(InMemoryCoreStore::default());
    let resolver = Arc::new(InMemoryAuthResolver::new(concat!(
        "monitor", "-ingest-", "test"
    )));
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store.clone(),
    ));
    let record = MonitorRecord {
        id: monitor_id.to_string(),
        project_id: PROJECT.to_string(),
        name: "Website".to_string(),
        monitor_type: "Website".to_string(),
        current_monitor_status_id: ONLINE.to_string(),
        is_active: true,
        is_monitoring_off: false,
        monitor_template_id: None,
        network_device_id: None,
        probe_ids: Vec::new(),
        suggested_cloud_resources: Vec::new(),
        label_ids: Vec::new(),
        ..MonitorRecord::default()
    };
    (store, state, record)
}

/// An evaluator on `pool`, writing statuses through `status`; the project
/// has no incident severity, so no record is opened.
fn evaluator(pool: &PgPool, status: Arc<dyn MonitorStatusWriter>) -> PgMonitorEvaluator {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let records = MonitorRecords::new(pool.clone(), Arc::new(service), &EnvSource::new());
    PgMonitorEvaluator::new(
        pool.clone(),
        status,
        records,
        Arc::new(LocalCacheBackend::new(100)),
    )
}

/// The worker on PostgreSQL's job queue, its gate open, running `job`'s reports.
pub(super) async fn worker(
    pool: &PgPool,
    job: Arc<dyn IngestJob>,
) -> Result<WorkerRuntime, Box<dyn Error>> {
    let config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
    ]));
    let queue = PgQueueBackend::new(pool.clone());
    queue.ensure_schema().await?;
    let runtime = WorkerRuntime::new(
        config,
        Arc::new(queue),
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    );
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    register(&runtime, &[job]);
    // The worker works the queue the reports wait in.
    assert!(runtime.driven_queues().contains(&QueueName::MonitorIngest));
    Ok(runtime)
}

/// Queues a probe's check as ou-ingest queues one.
async fn enqueue(pool: &PgPool, data: Value) -> Result<i64, Box<dyn Error>> {
    let job = ingest_job(jobs::PROBE_INGEST, data);
    Ok(PgJobQueue::new(pool.clone())
        .enqueue(&job)
        .await?
        .ok_or("a queued job")?)
}

/// The worker runs the next report waiting: whether it succeeded, and how
/// it was handed back when it failed. `None` when none is waiting.
async fn run_next(
    runtime: &WorkerRuntime,
) -> Result<Option<(bool, Option<NackOutcome>)>, Box<dyn Error>> {
    match runtime.process_next_job(QUEUE).await? {
        None => Ok(None),
        Some(JobProcessOutcome::OneOff {
            job_name,
            succeeded,
            nack,
            ..
        }) => {
            assert_eq!(job_name, jobs::PROBE_INGEST);
            Ok(Some((succeeded, nack)))
        }
        Some(other) => Err(format!("not a report's job: {other:?}").into()),
    }
}

pub(super) async fn job_state(pool: &PgPool, id: i64) -> Result<(String, i32), sqlx::Error> {
    let row = sqlx::query(r#"SELECT "status", "attempts" FROM "ou_jobs" WHERE "id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok((row.try_get("status")?, row.try_get("attempts")?))
}

/// Makes a job that waits for its retry ready now.
async fn make_ready(pool: &PgPool, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = NOW() WHERE "id" = $1"#)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

#[test]
fn reports_are_queued_for_the_worker_as_node_queues_them() {
    assert_eq!(QUEUE, QueueName::MonitorIngest);
    let job = ingest_job(jobs::PROBE_INGEST, json!({ "probeId": "p" }));
    assert_eq!(job.queue, "MonitorIngest");
    assert_eq!(job.payload["jobName"], "probe-ingest");
    assert_eq!(job.payload["isScheduledRun"], false);
    assert!(job.payload["dueAt"].is_string());
    assert_eq!(job.payload["data"], json!({ "probeId": "p" }));
    // Node's MonitorIngest queue: three attempts.
    assert_eq!(job.max_attempts, 3);
}

#[tokio::test]
async fn a_probe_check_off_the_queue_sets_its_monitor_status_without_its_secrets() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed(&pool, 1).await?;
    let (store, state, record) = domain(seeded.monitor_id);
    store.upsert_monitor(record).await?;
    let evaluator = evaluator(&pool, Arc::new(CoreStatusWriter::new(state)));
    let job = Arc::new(ProbeCheckJob::new(evaluator));
    assert_eq!(job.job_name(), "probe-ingest");
    assert!(format!("{job:?}").starts_with("ProbeCheckJob"));
    let runtime = worker(&pool, job.clone()).await?;

    // Nothing waiting.
    assert_eq!(run_next(&runtime).await?, None);

    // The route wrote the sender beside a check that names no probe.
    let sender = seeded.probes[0].to_string().to_uppercase();
    let data = json!({ "probeId": sender, "probeMonitorResponse": seeded.offline_check()? });
    let evaluation = job.apply(&data).await?.ok_or("an evaluation")?;
    assert_eq!(evaluation.status_changed_to.as_deref(), Some(OFFLINE));
    let root_cause = evaluation.root_cause.unwrap_or_default();
    assert!(
        root_cause.contains("https://api.example.com after 3 attempts."),
        "{root_cause}"
    );
    assert!(!root_cause.contains("abc123"), "{root_cause}");
    let monitor = store
        .get_monitor(&seeded.monitor_id.to_string())
        .await?
        .ok_or("the monitor")?;
    assert_eq!(monitor.current_monitor_status_id, OFFLINE);

    // Run by the worker off the queue, it completes its job.
    let id = enqueue(&pool, data).await?;
    assert_eq!(run_next(&runtime).await?, Some((true, None)));
    assert_eq!(job_state(&pool, id).await?, ("completed".to_string(), 1));
    Ok(())
}

#[tokio::test]
async fn reports_node_refuses_are_dropped_and_completed() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed(&pool, 1).await?;
    let (store, state, record) = domain(seeded.monitor_id);
    store.upsert_monitor(record).await?;
    let evaluator = evaluator(&pool, Arc::new(CoreStatusWriter::new(state)));
    let job = Arc::new(ProbeCheckJob::new(evaluator));
    let runtime = worker(&pool, job.clone()).await?;
    let sender = seeded.probes[0].to_string();
    let check = seeded.offline_check()?;
    let mut unknown_monitor = check.clone();
    unknown_monitor["monitorId"] = json!(Uuid::new_v4().to_string());
    let mut other_probe = check.clone();
    other_probe["probeId"] = json!(Uuid::new_v4().to_string());

    for (data, reason) in [
        (
            json!({ "probeMonitorResponse": check }),
            REPORTING_PROBE_NOT_KNOWN_MESSAGE,
        ),
        (
            json!({ "probeId": sender, "probeMonitorResponse": "not a check" }),
            PROBE_RESPONSE_NOT_FOUND_MESSAGE,
        ),
        (
            json!({ "probeId": sender, "probeMonitorResponse": other_probe }),
            PROBE_REPORTS_ONLY_ITS_OWN_RESULTS_MESSAGE,
        ),
        (
            json!({ "probeId": sender, "probeMonitorResponse": unknown_monitor }),
            refusals::MONITOR_NOT_FOUND,
        ),
    ] {
        assert_eq!(
            job.apply(&data).await,
            Err(IngestError::Dropped(reason.to_string()))
        );
        let id = enqueue(&pool, data).await?;
        assert_eq!(run_next(&runtime).await?, Some((true, None)));
        assert_eq!(job_state(&pool, id).await?, ("completed".to_string(), 1));
    }

    // A JavaScript Expression filter is now evaluated via `ou-sandbox` instead of dropped.
    let second = seed(&pool, 1).await?;
    let (_, _, second_record) = domain(second.monitor_id);
    store.upsert_monitor(second_record).await?;
    let mut js_steps: Value =
        sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(second.monitor_id)
            .fetch_one(&pool)
            .await?;
    js_steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]["value"]
        ["monitorCriteriaInstanceArray"][0]["value"]["filters"] = json!([{
        "checkOn": "JavaScript Expression",
        "filterType": "True",
        "value": "true",
    }]);
    sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
        .bind(second.monitor_id)
        .bind(js_steps)
        .execute(&pool)
        .await?;
    let mut js_check = check.clone();
    js_check["monitorId"] = json!(second.monitor_id.to_string());
    let data = json!({
        "probeId": second.probes[0].to_string(),
        "probeMonitorResponse": js_check,
    });
    let evaluated = job
        .apply(&data)
        .await?
        .ok_or("JavaScript expression check should evaluate")?;
    assert!(
        evaluated.criteria_met_id.is_some(),
        "expected JS expression `true` to match criteria"
    );
    // A job queued with nothing in it is refused the same way.
    let id = PgJobQueue::new(pool.clone())
        .enqueue(&ou_jobs::EnqueueJob::new(
            "MonitorIngest",
            json!({ "jobName": jobs::PROBE_INGEST }),
        ))
        .await?
        .ok_or("a queued job")?;
    assert_eq!(run_next(&runtime).await?, Some((true, None)));
    assert_eq!(job_state(&pool, id).await?, ("completed".to_string(), 1));
    Ok(())
}

/// A status store that cannot be written.
#[derive(Debug)]
struct Unwritable;

#[async_trait::async_trait]
impl MonitorStatusWriter for Unwritable {
    async fn current_status(&self, _monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        Ok(Some(ONLINE.to_string()))
    }

    async fn last_status(&self, _monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        Ok(Some(ONLINE.to_string()))
    }

    async fn change_status(&self, _change: StatusChange) -> Result<StatusWrite, EvaluationError> {
        Err(DomainError::Internal("the status store is down".to_string()).into())
    }
}

#[tokio::test]
async fn a_failed_write_is_tried_three_times_as_node_does() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed(&pool, 1).await?;
    let evaluator = evaluator(&pool, Arc::new(Unwritable));
    let runtime = worker(&pool, Arc::new(ProbeCheckJob::new(evaluator))).await?;
    let id = enqueue(
        &pool,
        json!({ "probeId": seeded.probes[0].to_string(), "probeMonitorResponse": seeded.offline_check()? }),
    )
    .await?;
    // Five seconds before the second attempt, ten before the third.
    for (attempt, wait) in [(1, 5), (2, 10)] {
        assert_eq!(
            run_next(&runtime).await?,
            Some((
                false,
                Some(NackOutcome::ScheduledRetry {
                    retry_delay: Duration::from_secs(wait)
                })
            ))
        );
        assert_eq!(job_state(&pool, id).await?, ("queued".to_string(), attempt));
        // Not ready before its wait is over.
        assert_eq!(run_next(&runtime).await?, None);
        make_ready(&pool, id).await?;
    }
    assert_eq!(
        run_next(&runtime).await?,
        Some((false, Some(NackOutcome::DeadLettered)))
    );
    assert_eq!(job_state(&pool, id).await?, ("dead_letter".to_string(), 3));
    let error: String = sqlx::query_scalar(r#"SELECT "last_error" FROM "ou_jobs" WHERE "id" = $1"#)
        .bind(id)
        .fetch_one(&pool)
        .await?;
    assert!(
        error.contains("The monitor's status could not be written: the status store is down"),
        "{error}"
    );
    Ok(())
}
