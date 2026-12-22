//! A probe's check applied to its monitor against PostgreSQL: the monitor,
//! its probes and statuses read from rows written as Node writes them, the
//! verdict pinned to Node's (`fixtures/node_criteria_verdicts.json`), and the
//! status change written through ou-domain-core's status timeline.

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, InMemoryCoreStore, MonitorRecord, MonitorStore,
};
use ou_monitor::evaluator::{
    default_status_root_causes, refusals, CoreStatusWriter, EvaluationError, MonitorStatusWriter,
    PgMonitorEvaluator, StatusChange, StatusWrite, PROBED_MONITOR_TYPES,
};
use ou_monitor::incoming_request::to_millisecond;
use ou_monitor::records::MonitorRecords;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const NODE_VERDICTS: &str = include_str!("../fixtures/node_criteria_verdicts.json");
const NODE_MONITORS: &str = include_str!("../fixtures/node_claimed_monitors.json");

// The ids Node's fixture steps were written with.
const PROJECT: &str = "6a0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c4";
const ONLINE: &str = "00000000-0000-4000-8000-000000000001";
const OFFLINE: &str = "00000000-0000-4000-8000-000000000002";

fn node_monitor(name: &str) -> Result<Value, Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(NODE_MONITORS)?;
    Ok(cases
        .into_iter()
        .find(|case| case["name"] == name)
        .ok_or("a fixture monitor")?["row"]
        .clone())
}

/// Node's verdict for a Website check, with the criteria alone in the step.
fn node_verdict(response: &str, criteria: &str) -> Result<Value, Box<dyn Error>> {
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

async fn seed_project(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Project', 'project')"#,
    )
    .bind(Uuid::parse_str(PROJECT).unwrap_or_default())
    .execute(pool)
    .await?;
    for (id, name, operational) in [(ONLINE, "Operational", true), (OFFLINE, "Offline", false)] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
               VALUES ($1, 1, $2, $3, $3, '#00ff00', 1, $4)"#,
        )
        .bind(Uuid::parse_str(id).unwrap_or_default())
        .bind(Uuid::parse_str(PROJECT).unwrap_or_default())
        .bind(name)
        .bind(operational)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn seed_monitor(pool: &PgPool, row: &Value, monitor_type: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
             "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, $3, $3, $4, $5, $6)"#,
    )
    .bind(id)
    .bind(Uuid::parse_str(PROJECT).unwrap_or_default())
    .bind(format!("monitor-{id}"))
    .bind(monitor_type)
    .bind(Uuid::parse_str(ONLINE).unwrap_or_default())
    .bind(&row["monitorSteps"])
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_probe(pool: &PgPool, monitor_id: Uuid, enabled: bool) -> Result<Uuid, sqlx::Error> {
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
           VALUES (1, $1, $2, $3, $4)"#,
    )
    .bind(Uuid::parse_str(PROJECT).unwrap_or_default())
    .bind(probe)
    .bind(monitor_id)
    .bind(enabled)
    .execute(pool)
    .await?;
    Ok(probe)
}

fn check(row: &Value, monitor_id: Uuid, probe: Uuid, response: &Value) -> Value {
    let mut check = response.clone();
    if let Some(check) = check.as_object_mut() {
        check.insert("monitorId".to_string(), json!(monitor_id.to_string()));
        check.insert("probeId".to_string(), json!(probe.to_string()));
        check.insert(
            "monitorStepId".to_string(),
            row["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"]["id"].clone(),
        );
    }
    check
}

/// The core's state, its monitors' status locks taken from `locks`.
fn domain_with(locks: Arc<dyn DistributedLock>) -> (Arc<InMemoryCoreStore>, Arc<CoreDomainState>) {
    let store = Arc::new(InMemoryCoreStore::default());
    let resolver = Arc::new(InMemoryAuthResolver::new(concat!(
        "monitor",
        "-evaluator-",
        "test"
    )));
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store.clone(),
    );
    state.monitor_locks = locks;
    (store, Arc::new(state))
}

fn domain() -> (Arc<InMemoryCoreStore>, Arc<CoreDomainState>) {
    domain_with(Arc::new(LocalCacheBackend::new(100)))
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

fn monitor_record(id: Uuid) -> MonitorRecord {
    MonitorRecord {
        id: id.to_string(),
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
    }
}

#[tokio::test]
async fn a_check_sets_the_status_its_criteria_name_as_node_does() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let row = node_monitor("website-default")?;
    let monitor_id = seed_monitor(&pool, &row, "Website").await?;
    let probe = seed_probe(&pool, monitor_id, true).await?;
    let (store, state) = domain();
    store.upsert_monitor(monitor_record(monitor_id)).await?;
    let writer = CoreStatusWriter::new(state);
    assert!(format!("{writer:?}").starts_with("CoreStatusWriter"));
    let evaluator = evaluator(&pool, Arc::new(writer));
    assert!(format!("{evaluator:?}").starts_with("PgMonitorEvaluator"));
    let now = Utc
        .with_ymd_and_hms(2026, 12, 13, 0, 0, 0)
        .single()
        .ok_or("a time")?;

    // Offline: Node's criteria, root cause and status.
    let offline = node_verdict("offline", "Check if Website monitor is offline")?;
    let evaluation = evaluator
        .evaluate_probe_response(
            &check(&row, monitor_id, probe, &offline["probeResponse"]),
            now,
        )
        .await?;
    assert_eq!(
        evaluation.criteria_met_id.as_deref(),
        offline["criteriaMetId"].as_str()
    );
    assert_eq!(
        evaluation.root_cause.as_deref(),
        offline["rootCause"].as_str()
    );
    assert_eq!(evaluation.status_changed_to.as_deref(), Some(OFFLINE));
    assert!(evaluation.incidents_opened.is_empty());
    let record = store
        .get_monitor(&monitor_id.to_string())
        .await?
        .ok_or("the monitor")?;
    assert_eq!(record.current_monitor_status_id, OFFLINE);
    let timeline = store.list_monitor_timeline(&monitor_id.to_string()).await?;
    assert_eq!(timeline.len(), 1);
    assert!(!timeline[0].is_operational);
    assert_eq!(timeline[0].starts_at_ms, now.timestamp_millis());
    // With the check's root cause, its owners to be told, as Node writes it.
    assert_eq!(
        timeline[0].root_cause.as_deref(),
        offline["rootCause"].as_str()
    );
    assert!(!timeline[0].is_owner_notified);

    // Still offline: nothing more is written.
    let again = evaluator
        .evaluate_probe_response(
            &check(&row, monitor_id, probe, &offline["probeResponse"]),
            now,
        )
        .await?;
    assert_eq!(again.status_changed_to, None);
    assert_eq!(
        store
            .list_monitor_timeline(&monitor_id.to_string())
            .await?
            .len(),
        1
    );

    // Online again.
    let online = node_verdict("online200", "Check if Website monitor is online")?;
    let evaluation = evaluator
        .evaluate_probe_response(
            &check(&row, monitor_id, probe, &online["probeResponse"]),
            now,
        )
        .await?;
    assert_eq!(
        evaluation.root_cause.as_deref(),
        online["rootCause"].as_str()
    );
    assert_eq!(evaluation.status_changed_to.as_deref(), Some(ONLINE));
    assert!(evaluation.incidents_resolved.is_empty());
    let timeline = store.list_monitor_timeline(&monitor_id.to_string()).await?;
    assert_eq!(timeline.len(), 2);
    assert!(timeline[1].is_operational);

    // Offline, then a check that meets no criteria: back to the default
    // status, as its latest timeline row is another.
    evaluator
        .evaluate_probe_response(
            &check(&row, monitor_id, probe, &offline["probeResponse"]),
            now,
        )
        .await?;
    let no_code = node_verdict("noCode", "Check if Website monitor is offline")?;
    let no_criteria = check(&row, monitor_id, probe, &no_code["probeResponse"]);
    let evaluation = evaluator.evaluate_probe_response(&no_criteria, now).await?;
    assert_eq!(evaluation.criteria_met_id, None);
    assert_eq!(evaluation.status_changed_to.as_deref(), Some(ONLINE));
    let timeline = store.list_monitor_timeline(&monitor_id.to_string()).await?;
    assert_eq!(timeline.len(), 4);
    assert!(timeline[3].is_operational);
    // Its owners told already, as Node writes a move back to the default.
    assert_eq!(
        timeline[3].root_cause.as_deref(),
        Some(default_status_root_causes::NO_CRITERIA_MET)
    );
    assert!(timeline[3].is_owner_notified);
    // At the default status already: nothing more.
    let again = evaluator.evaluate_probe_response(&no_criteria, now).await?;
    assert_eq!(again.status_changed_to, None);

    // A check for a step the monitor no longer has is judged against its
    // first step (`findStepToJudge`).
    let mut stale = check(&row, monitor_id, probe, &offline["probeResponse"]);
    stale["monitorStepId"] = json!(Uuid::new_v4().to_string());
    let evaluation = evaluator.evaluate_probe_response(&stale, now).await?;
    assert_eq!(
        evaluation.criteria_met_id.as_deref(),
        offline["criteriaMetId"].as_str()
    );
    assert_eq!(evaluation.status_changed_to.as_deref(), Some(OFFLINE));
    assert_eq!(evaluation.monitor_id, monitor_id.to_string());
    assert_eq!(evaluation.project_id, PROJECT);

    // Another monitor checked twice with the same answer: the timeline
    // keeps its status from being written twice. Its status is written only
    // for a monitor the status store holds, as Node's foreign key allows.
    let unknown = seed_monitor(&pool, &row, "Website").await?;
    store.upsert_monitor(monitor_record(unknown)).await?;
    let unknown_probe = seed_probe(&pool, unknown, true).await?;
    let first = evaluator
        .evaluate_probe_response(
            &check(&row, unknown, unknown_probe, &offline["probeResponse"]),
            now,
        )
        .await?;
    assert_eq!(first.status_changed_to.as_deref(), Some(OFFLINE));
    let second = evaluator
        .evaluate_probe_response(
            &check(&row, unknown, unknown_probe, &offline["probeResponse"]),
            now,
        )
        .await?;
    assert_eq!(second.status_changed_to, None);
    Ok(())
}

#[tokio::test]
async fn refuses_checks_node_refuses() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let row = node_monitor("website-default")?;
    let (_, state) = domain();
    let evaluator = evaluator(&pool, Arc::new(CoreStatusWriter::new(state)));
    let now = Utc::now();
    let offline = node_verdict("offline", "Check if Website monitor is offline")?;
    let refused = |result: Result<_, EvaluationError>| match result {
        Err(EvaluationError::Refused(message)) => Some(message),
        _ => None,
    };

    let monitor_id = seed_monitor(&pool, &row, "Website").await?;
    let probe = seed_probe(&pool, monitor_id, true).await?;
    let gone = check(&row, Uuid::new_v4(), probe, &offline["probeResponse"]);
    assert_eq!(
        refused(evaluator.evaluate_probe_response(&gone, now).await),
        Some(refusals::MONITOR_NOT_FOUND)
    );
    assert_eq!(
        refused(evaluator.evaluate_probe_response(&json!({}), now).await),
        Some(refusals::MONITOR_NOT_FOUND)
    );
    let stranger = check(&row, monitor_id, Uuid::new_v4(), &offline["probeResponse"]);
    assert_eq!(
        refused(evaluator.evaluate_probe_response(&stranger, now).await),
        Some(refusals::PROBE_NOT_ASSIGNED)
    );
    for (column, refusal) in [
        (
            "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
            refusals::MONITOR_DISABLED_BY_MAINTENANCE,
        ),
        (
            "disableActiveMonitoringBecauseOfManualIncident",
            refusals::MONITOR_DISABLED_BY_MANUAL_INCIDENT,
        ),
        ("disableActiveMonitoring", refusals::MONITOR_DISABLED),
        ("isArchived", refusals::MONITOR_ARCHIVED),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "Monitor" SET "{column}" = true WHERE "_id" = $1"#
        )))
        .bind(monitor_id)
        .execute(&pool)
        .await?;
        let checked = check(&row, monitor_id, probe, &offline["probeResponse"]);
        assert_eq!(
            refused(evaluator.evaluate_probe_response(&checked, now).await),
            Some(refusal)
        );
    }

    // A monitor no probe checks.
    let manual = node_monitor("steps-null")?;
    let manual_id = seed_monitor(&pool, &manual, "Manual").await?;
    let manual_probe = seed_probe(&pool, manual_id, true).await?;
    let checked = check(&manual, manual_id, manual_probe, &offline["probeResponse"]);
    assert_eq!(
        refused(evaluator.evaluate_probe_response(&checked, now).await),
        Some(refusals::PROBE_NOT_ASSIGNED)
    );
    assert!(PROBED_MONITOR_TYPES.contains(&"SSL Certificate"));
    Ok(())
}

#[tokio::test]
async fn leaves_alone_what_it_cannot_judge_as_node_does() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    ou_testkit::trace_everything();
    seed_project(&pool).await?;
    let row = node_monitor("website-default")?;
    let (store, state) = domain();
    let evaluator = evaluator(&pool, Arc::new(CoreStatusWriter::new(state)));
    let now = Utc::now();
    let offline = node_verdict("offline", "Check if Website monitor is offline")?;

    // Two enabled probes: probe 1 alone waits for agreement (status unchanged),
    // and probe 2 agreeing applies the offline status transition.
    let monitor_id = seed_monitor(&pool, &row, "Website").await?;
    store.upsert_monitor(monitor_record(monitor_id)).await?;
    let probe = seed_probe(&pool, monitor_id, true).await?;
    let probe_two = seed_probe(&pool, monitor_id, true).await?;
    seed_probe(&pool, monitor_id, false).await?;
    let checked = check(&row, monitor_id, probe, &offline["probeResponse"]);
    let first = evaluator.evaluate_probe_response(&checked, now).await?;
    assert_eq!(first.status_changed_to, None);
    assert!(store
        .list_monitor_timeline(&monitor_id.to_string())
        .await?
        .is_empty());
    let checked_two = check(&row, monitor_id, probe_two, &offline["probeResponse"]);
    let second = evaluator.evaluate_probe_response(&checked_two, now).await?;
    assert_eq!(second.status_changed_to.as_deref(), Some(OFFLINE));
    assert_eq!(
        store
            .list_monitor_timeline(&monitor_id.to_string())
            .await?
            .len(),
        1
    );

    // A criteria that sets a status from another project: skipped, as Node skips it.
    let mut foreign = row.clone();
    let criteria = &mut foreign["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"]
        ["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"];
    criteria["monitorStatusId"] = json!(Uuid::new_v4().to_string());
    let foreign_id = seed_monitor(&pool, &foreign, "Website").await?;
    let foreign_probe = seed_probe(&pool, foreign_id, true).await?;
    let checked = check(
        &foreign,
        foreign_id,
        foreign_probe,
        &offline["probeResponse"],
    );
    let evaluation = evaluator.evaluate_probe_response(&checked, now).await?;
    assert!(evaluation.criteria_met_id.is_some());
    assert_eq!(evaluation.status_changed_to, None);
    // Measured for the first time, truncated to millisecond precision as Node's
    // Date keeps it (#14215).
    assert_eq!(
        first_measured(&pool, foreign_id).await?,
        Some(to_millisecond(now))
    );

    // A monitor without steps: nothing to judge it on.
    let stepless = seed_monitor(&pool, &json!({ "monitorSteps": null }), "Website").await?;
    let stepless_probe = seed_probe(&pool, stepless, true).await?;
    let mut checked = offline["probeResponse"].clone();
    checked["monitorId"] = json!(stepless.to_string());
    checked["probeId"] = json!(stepless_probe.to_string());
    let evaluation = evaluator.evaluate_probe_response(&checked, now).await?;
    assert_eq!(evaluation.criteria_met_id, None);
    assert!(store
        .list_monitor_timeline(&stepless.to_string())
        .await?
        .is_empty());

    // A blocked project's monitor: nothing judged, nothing changed
    // (`ProjectService.isProjectBlocked`).
    let set_blocked = |blocked: bool| {
        sqlx::query(r#"UPDATE "Project" SET "isBlocked" = $2 WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(PROJECT).unwrap_or_default())
            .bind(blocked)
            .execute(&pool)
    };
    set_blocked(true).await?;
    let blocked = seed_monitor(&pool, &row, "Website").await?;
    store.upsert_monitor(monitor_record(blocked)).await?;
    let blocked_probe = seed_probe(&pool, blocked, true).await?;
    let checked = check(&row, blocked, blocked_probe, &offline["probeResponse"]);
    let evaluation = evaluator.evaluate_probe_response(&checked, now).await?;
    assert_eq!(evaluation.criteria_met_id, None);
    assert_eq!(evaluation.monitor_id, blocked.to_string());
    assert_eq!(first_measured(&pool, blocked).await?, None);
    assert!(store
        .list_monitor_timeline(&blocked.to_string())
        .await?
        .is_empty());
    set_blocked(false).await?;
    let evaluation = evaluator.evaluate_probe_response(&checked, now).await?;
    assert_eq!(evaluation.status_changed_to.as_deref(), Some(OFFLINE));

    // When it was first measured cannot be written down: the check is
    // judged all the same.
    sqlx::query(
        r#"CREATE FUNCTION refuse_first_measure() RETURNS trigger LANGUAGE plpgsql AS $body$
           BEGIN RAISE EXCEPTION 'the first measure is refused'; END $body$"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER refuse_first_measure BEFORE UPDATE OF "firstMeasuredAt" ON "Monitor"
           FOR EACH ROW EXECUTE FUNCTION refuse_first_measure()"#,
    )
    .execute(&pool)
    .await?;
    let unmeasured = seed_monitor(&pool, &row, "Website").await?;
    store.upsert_monitor(monitor_record(unmeasured)).await?;
    let unmeasured_probe = seed_probe(&pool, unmeasured, true).await?;
    let checked = check(
        &row,
        unmeasured,
        unmeasured_probe,
        &offline["probeResponse"],
    );
    let evaluation = evaluator.evaluate_probe_response(&checked, now).await?;
    assert_eq!(evaluation.status_changed_to.as_deref(), Some(OFFLINE));
    assert_eq!(first_measured(&pool, unmeasured).await?, None);

    // The database gone: an error to retry.
    pool.close().await;
    let result = evaluator.evaluate_probe_response(&checked, now).await;
    assert!(
        matches!(result, Err(EvaluationError::Database(_))),
        "{result:?}"
    );
    Ok(())
}

/// When the monitor was first measured.
async fn first_measured(
    pool: &PgPool,
    monitor: Uuid,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "firstMeasuredAt" FROM "Monitor" WHERE "_id" = $1"#)
        .bind(monitor)
        .fetch_one(pool)
        .await
}

/// A lock nobody can take: Valkey is down.
#[derive(Debug, Default)]
struct Unreachable {
    acquires: AtomicUsize,
}

#[async_trait]
impl DistributedLock for Unreachable {
    async fn acquire(&self, _key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        self.acquires.fetch_add(1, Ordering::SeqCst);
        Err(CacheError::Backend("the cache is unreachable".to_string()))
    }

    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        Ok(false)
    }
}

fn at(hour: u32) -> Result<DateTime<Utc>, Box<dyn Error>> {
    Ok(Utc
        .with_ymd_and_hms(2026, 12, 13, hour, 0, 0)
        .single()
        .ok_or("a time")?)
}

#[tokio::test]
async fn a_status_the_lock_keeps_out_is_skipped_as_node_skips_it() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let row = node_monitor("website-default")?;
    let monitor_id = seed_monitor(&pool, &row, "Website").await?;
    let probe = seed_probe(&pool, monitor_id, true).await?;
    let locks = Arc::new(Unreachable::default());
    let (store, state) = domain_with(locks.clone());
    store.upsert_monitor(monitor_record(monitor_id)).await?;
    let evaluator = evaluator(&pool, Arc::new(CoreStatusWriter::new(state)));
    let offline = node_verdict("offline", "Check if Website monitor is offline")?;
    let no_code = node_verdict("noCode", "Check if Website monitor is offline")?;

    // The criteria's status: the lock cannot be had, so the change is
    // skipped for the next check to make, and the rest goes on.
    let checked = check(&row, monitor_id, probe, &offline["probeResponse"]);
    let evaluation = evaluator.evaluate_probe_response(&checked, at(1)?).await?;
    assert!(evaluation.criteria_met_id.is_some());
    assert_eq!(evaluation.status_changed_to, None);
    assert_eq!(locks.acquires.load(Ordering::SeqCst), 1);

    // The default status, for a monitor at another one: skipped too.
    store
        .upsert_monitor(MonitorRecord {
            current_monitor_status_id: OFFLINE.to_string(),
            ..monitor_record(monitor_id)
        })
        .await?;
    let checked = check(&row, monitor_id, probe, &no_code["probeResponse"]);
    let evaluation = evaluator.evaluate_probe_response(&checked, at(2)?).await?;
    assert_eq!(evaluation.criteria_met_id, None);
    assert_eq!(evaluation.status_changed_to, None);
    assert_eq!(locks.acquires.load(Ordering::SeqCst), 2);
    assert!(store
        .list_monitor_timeline(&monitor_id.to_string())
        .await?
        .is_empty());
    Ok(())
}

/// A status store where another check always got there first.
struct Raced;

#[async_trait]
impl MonitorStatusWriter for Raced {
    async fn current_status(&self, _monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        Ok(None)
    }

    async fn last_status(&self, _monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        Ok(None)
    }

    async fn change_status(&self, _change: StatusChange) -> Result<StatusWrite, EvaluationError> {
        Ok(StatusWrite::AlreadySet)
    }
}

#[tokio::test]
async fn a_status_another_check_wrote_first_is_left_as_node_leaves_it() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let row = node_monitor("website-default")?;
    let monitor_id = seed_monitor(&pool, &row, "Website").await?;
    let probe = seed_probe(&pool, monitor_id, true).await?;
    let offline = node_verdict("offline", "Check if Website monitor is offline")?;
    let checked = check(&row, monitor_id, probe, &offline["probeResponse"]);

    // Through the evaluator: no change of its own.
    let raced = evaluator(&pool, Arc::new(Raced));
    let evaluation = raced.evaluate_probe_response(&checked, at(1)?).await?;
    assert!(evaluation.criteria_met_id.is_some());
    assert_eq!(evaluation.status_changed_to, None);

    // The core refuses the status the latest timeline row has, which the
    // writer reads as written already.
    let (store, state) = domain();
    store.upsert_monitor(monitor_record(monitor_id)).await?;
    let writer = CoreStatusWriter::new(state);
    let change = StatusChange {
        project_id: PROJECT.to_string(),
        monitor_id: monitor_id.to_string(),
        monitor_status_id: OFFLINE.to_string(),
        is_operational: false,
        starts_at: at(1)?,
        root_cause: "Down.".to_string(),
        is_owner_notified: false,
        status_change_log: None,
    };
    assert_eq!(
        writer.change_status(change.clone()).await?,
        StatusWrite::Written
    );
    assert_eq!(writer.change_status(change).await?, StatusWrite::AlreadySet);
    assert_eq!(
        writer
            .last_status(&monitor_id.to_string())
            .await?
            .as_deref(),
        Some(OFFLINE)
    );
    Ok(())
}
