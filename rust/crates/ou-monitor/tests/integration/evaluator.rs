//! A probe's check applied to its monitor against PostgreSQL: the monitor,
//! its probes and statuses read from rows written as Node writes them, the
//! verdict pinned to Node's (`fixtures/node_criteria_verdicts.json`), and the
//! status change written through ou-domain-core's status timeline.

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, InMemoryCoreStore, MonitorRecord, MonitorStore,
};
use ou_monitor::evaluator::{
    default_status_root_causes, refusals, CoreStatusWriter, EvaluationError, MonitorStatusWriter,
    PgMonitorEvaluator, StatusChange, StatusWrite,
};
use ou_monitor::incoming_request::to_millisecond;
use ou_monitor::maintenance_suppression::{
    load_resources_under_ongoing_maintenance, ResourceKeySet, MAINTENANCE_SUPPRESSION_NAMESPACE,
};
use ou_monitor::monitor_log::persist_probe_last_monitoring_log;
use ou_monitor::records::MonitorRecords;
use ou_monitor_text::monitor_types::is_probed_monitor_type;
use ou_runtime::testing::OtherWork;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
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

/// A monitor of Node's without the criteria that brings it back: when no criteria is met it has
/// its default status.
fn without_recovery(mut row: Value) -> Result<Value, Box<dyn Error>> {
    let criteria = row.pointer_mut(
        "/monitorSteps/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray",
    );
    let criteria = criteria.and_then(Value::as_array_mut);
    criteria.ok_or("the criteria")?.truncate(1);
    Ok(row)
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

    // Offline, then a check that meets no criteria: the monitor stays offline, as one of its
    // criteria says when it is back.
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
    assert_eq!(evaluation.status_changed_to, None);

    // Without such a criteria it goes back to the default status, as its latest timeline row is
    // another.
    let row = without_recovery(row)?;
    sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
        .bind(monitor_id)
        .bind(&row["monitorSteps"])
        .execute(&pool)
        .await?;
    let evaluation = evaluator.evaluate_probe_response(&no_criteria, now).await?;
    assert_eq!(evaluation.criteria_met_id, None);
    assert_eq!(evaluation.status_changed_to.as_deref(), Some(ONLINE));
    let timeline = store.list_monitor_timeline(&monitor_id.to_string()).await?;
    assert_eq!(timeline.len(), 4);
    assert!(timeline[3].is_operational);
    // Its owners are to be told that it is back, though no incident ended.
    assert_eq!(
        timeline[3].root_cause.as_deref(),
        Some(default_status_root_causes::NO_CRITERIA_MET)
    );
    assert!(!timeline[3].is_owner_notified);
    // At the default status already: nothing more.
    let again = evaluator.evaluate_probe_response(&no_criteria, now).await?;
    assert_eq!(again.status_changed_to, None);

    // A check for a step the monitor no longer has is ignored rather than
    // evaluated against the monitor's first step (#21668).
    let mut stale = check(&row, monitor_id, probe, &offline["probeResponse"]);
    stale["monitorStepId"] = json!(Uuid::new_v4().to_string());
    let evaluation = evaluator.evaluate_probe_response(&stale, now).await?;
    assert_eq!(evaluation.criteria_met_id, None);
    assert_eq!(evaluation.status_changed_to, None);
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
    assert!(is_probed_monitor_type("SSL Certificate"));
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
    let row = without_recovery(node_monitor("website-default")?)?;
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

#[derive(Debug)]
struct AlertCreateHook {
    created_state_id: Uuid,
}

#[async_trait]
impl ModelHooks for AlertCreateHook {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if ctx.table.table_name == "Alert" {
            create_by
                .data
                .entry("currentAlertStateId".to_string())
                .or_insert_with(|| json!(self.created_state_id.to_string()));
        }
        Ok(OnCreate::new(create_by))
    }
}

fn evaluator_with_alerts(
    pool: &PgPool,
    status: Arc<dyn MonitorStatusWriter>,
    created_alert_state_id: Uuid,
) -> Result<PgMonitorEvaluator, Box<dyn Error>> {
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "Alert",
        Arc::new(AlertCreateHook {
            created_state_id: created_alert_state_id,
        }),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let records = MonitorRecords::new(pool.clone(), Arc::new(service), &EnvSource::new());
    Ok(PgMonitorEvaluator::new(
        pool.clone(),
        status,
        records,
        Arc::new(LocalCacheBackend::new(100)),
    ))
}

async fn seed_alert_states_and_severity(pool: &PgPool) -> Result<(Uuid, Uuid), sqlx::Error> {
    let project_id = Uuid::parse_str(PROJECT).unwrap_or_default();
    let severity_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let created_state_id = Uuid::new_v4();
    let resolved_state_id = Uuid::new_v4();
    for (id, name, order, created, resolved) in [
        (created_state_id, "Triggered", 1i16, true, false),
        (resolved_state_id, "Resolved", 2, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#ff0000', $4, $5, $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(order)
        .bind(created)
        .bind(resolved)
        .execute(pool)
        .await?;
    }
    Ok((severity_id, created_state_id))
}

fn grouped_cpu_mem_steps(severity_id: Uuid) -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": ONLINE,
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-metrics",
                    "metricMonitor": {
                        "metricViewConfig": {
                            "queryConfigs": [
                                { "metricAliasData": { "metricVariable": "cpu" }, "metricQueryData": { "filterData": { "metricName": "host.cpu" } } },
                                { "metricAliasData": { "metricVariable": "memory" }, "metricQueryData": { "filterData": { "metricName": "host.memory" } } }
                            ],
                            "formulaConfigs": []
                        }
                    },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": "crit-cpu-95",
                                        "name": "CPU Critical",
                                        "filterCondition": "All",
                                        "changeMonitorStatus": true,
                                        "monitorStatusId": OFFLINE,
                                        "createAlerts": true,
                                        "alerts": [{
                                            "id": "tpl-cpu-crit",
                                            "title": "CPU Critical on {{seriesLabel}}",
                                            "description": "CPU > 95%",
                                            "alertSeverityId": severity_id.to_string(),
                                            "autoResolveAlert": true
                                        }],
                                        "filters": [{
                                            "checkOn": "Metric Value",
                                            "filterType": "Greater Than",
                                            "value": 95,
                                            "metricMonitorOptions": { "metricAlias": "cpu" }
                                        }]
                                    }
                                },
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": "warn-cpu-80",
                                        "name": "CPU Warning",
                                        "filterCondition": "All",
                                        "changeMonitorStatus": false,
                                        "createAlerts": true,
                                        "alerts": [{
                                            "id": "tpl-cpu-warn",
                                            "title": "CPU Warning on {{seriesLabel}}",
                                            "description": "CPU > 80%",
                                            "alertSeverityId": severity_id.to_string(),
                                            "autoResolveAlert": true
                                        }],
                                        "filters": [{
                                            "checkOn": "Metric Value",
                                            "filterType": "Greater Than",
                                            "value": 80,
                                            "metricMonitorOptions": { "metricAlias": "cpu" }
                                        }]
                                    }
                                },
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": "warn-mem-85",
                                        "name": "Memory Full",
                                        "filterCondition": "All",
                                        "changeMonitorStatus": false,
                                        "createAlerts": true,
                                        "alerts": [{
                                            "id": "tpl-mem-warn",
                                            "title": "Memory Full on {{seriesLabel}}",
                                            "description": "Memory > 85%",
                                            "alertSeverityId": severity_id.to_string(),
                                            "autoResolveAlert": true
                                        }],
                                        "filters": [{
                                            "checkOn": "Metric Value",
                                            "filterType": "Greater Than",
                                            "value": 85,
                                            "metricMonitorOptions": { "metricAlias": "memory" }
                                        }]
                                    }
                                }
                            ]
                        }
                    }
                }
            }]
        }
    })
}

#[tokio::test]
async fn criteria_bands_opens_distinct_measurement_alerts_but_suppresses_same_band() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let (severity_id, created_alert_state_id) = seed_alert_states_and_severity(&pool).await?;

    let steps = grouped_cpu_mem_steps(severity_id);
    let monitor_id = seed_monitor(&pool, &json!({ "monitorSteps": steps }), "Metrics").await?;
    let (store, state) = domain();
    store.insert_monitor(MonitorRecord {
        monitor_type: "Metrics".to_string(),
        ..monitor_record(monitor_id)
    });
    let eval = evaluator_with_alerts(
        &pool,
        Arc::new(CoreStatusWriter::new(state)),
        created_alert_state_id,
    )?;

    // Single host `web-01` breaches CPU (>95 AND >80, same band) AND Memory (>85, distinct band).
    let metric_view = json!({
        "queryConfigs": [
            { "metricAliasData": { "metricVariable": "cpu" }, "metricQueryData": { "filterData": { "metricName": "host.cpu" } } },
            { "metricAliasData": { "metricVariable": "memory" }, "metricQueryData": { "filterData": { "metricName": "host.memory" } } }
        ],
        "formulaConfigs": []
    });
    let payload = json!({
        "monitorId": monitor_id.to_string(),
        "monitorStepId": "step-metrics",
        "metricViewConfig": metric_view,
        "metricResult": [
            { "data": [{ "value": 98.0 }] },
            { "data": [{ "value": 92.0 }] }
        ],
        "seriesBreakdown": [
            {
                "labels": { "resource.host.name": "web-01" },
                "aggregatedResults": [
                    { "data": [{ "value": 98.0 }] },
                    { "data": [{ "value": 92.0 }] }
                ]
            }
        ]
    });

    let outcome = eval
        .evaluate_telemetry_response(monitor_id, Some("step-metrics"), &payload, Utc::now())
        .await?;
    assert_eq!(
        outcome.alerts_opened.len(),
        2,
        "expected exactly 2 alerts (CPU Critical + Memory Full; CPU Warning suppressed as same band)"
    );
    let rows = sqlx::query(
        r#"SELECT "createdCriteriaId" FROM "Alert" WHERE "monitorId" = $1 ORDER BY "createdCriteriaId""#,
    )
    .bind(monitor_id)
    .fetch_all(&pool)
    .await?;
    let criteria_ids: Vec<String> = rows
        .into_iter()
        .filter_map(|r| {
            r.try_get::<Option<String>, _>("createdCriteriaId")
                .ok()
                .flatten()
        })
        .collect();
    assert_eq!(
        criteria_ids,
        vec!["crit-cpu-95".to_string(), "warn-mem-85".to_string()]
    );
    Ok(())
}

#[tokio::test]
async fn maintenance_suppression_silences_only_maintained_series_and_honors_generation_cache(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let (severity_id, created_alert_state_id) = seed_alert_states_and_severity(&pool).await?;
    let project_id = Uuid::parse_str(PROJECT).unwrap_or_default();

    // Seed two hosts; attach ONLY `web-01` to an ongoing scheduled maintenance event
    // in a custom intermediate `"Verifying"` state between Ongoing and Ended.
    let host_maintained = Uuid::new_v4();
    let host_active = Uuid::new_v4();
    for (hid, ident) in [(host_maintained, "web-01"), (host_active, "web-02")] {
        sqlx::query(
            r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
               VALUES ($1, 1, $2, $3, $3, $3)"#,
        )
        .bind(hid)
        .bind(project_id)
        .bind(ident)
        .execute(&pool)
        .await?;
    }

    let ongoing_state = Uuid::new_v4();
    let verifying_state = Uuid::new_v4();
    let ended_state = Uuid::new_v4();
    for (sid, name, order, is_ongoing, is_ended) in [
        (ongoing_state, "Ongoing", 2i16, true, false),
        (verifying_state, "Verifying", 3, false, false),
        (ended_state, "Ended", 4, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState"
               ("_id", "version", "projectId", "name", "slug", "color", "order", "isOngoingState", "isEndedState")
               VALUES ($1, 1, $2, $3, $3, '#0000ff', $4, $5, $6)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(order)
        .bind(is_ongoing)
        .bind(is_ended)
        .execute(&pool)
        .await?;
    }

    let event_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
           VALUES ($1, 1, $2, 'Host upgrade', 'host-upgrade', $3, $4, $5)"#,
    )
    .bind(event_id)
    .bind(project_id)
    .bind(verifying_state)
    .bind(now - chrono::Duration::minutes(10))
    .bind(now + chrono::Duration::minutes(50))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceHost" ("scheduledMaintenanceId", "hostId")
           VALUES ($1, $2)"#,
    )
    .bind(event_id)
    .bind(host_maintained)
    .execute(&pool)
    .await?;

    let steps = grouped_cpu_mem_steps(severity_id);
    let monitor_id = seed_monitor(&pool, &json!({ "monitorSteps": steps }), "Metrics").await?;
    let (store, state) = domain();
    store.insert_monitor(MonitorRecord {
        monitor_type: "Metrics".to_string(),
        ..monitor_record(monitor_id)
    });
    let shared_cache = Arc::new(LocalCacheBackend::new(128));
    let eval = evaluator_with_alerts(
        &pool,
        Arc::new(CoreStatusWriter::new(state)),
        created_alert_state_id,
    )?
    .with_cache(Arc::clone(&shared_cache) as Arc<dyn CacheBackend>);

    let payload = json!({
        "monitorId": monitor_id.to_string(),
        "monitorStepId": "step-metrics",
        "metricViewConfig": {
            "queryConfigs": [
                { "metricAliasData": { "metricVariable": "cpu" }, "metricQueryData": { "filterData": { "metricName": "host.cpu" } } },
                { "metricAliasData": { "metricVariable": "memory" }, "metricQueryData": { "filterData": { "metricName": "host.memory" } } }
            ],
            "formulaConfigs": []
        },
        "metricResult": [{ "data": [{ "value": 98.0 }] }, { "data": [{ "value": 10.0 }] }],
        "seriesBreakdown": [
            {
                "labels": { "resource.host.name": "web-01" },
                "aggregatedResults": [{ "data": [{ "value": 98.0 }] }, { "data": [{ "value": 10.0 }] }]
            },
            {
                "labels": { "resource.host.name": "web-02" },
                "aggregatedResults": [{ "data": [{ "value": 98.0 }] }, { "data": [{ "value": 10.0 }] }]
            }
        ]
    });

    // 0. While PostgreSQL does not say what is under maintenance, nothing opens: `web-01` would
    //    page in the middle of its maintenance. The next check asks again.
    for (name, readable) in [
        (
            r#""ScheduledMaintenanceHost""#,
            r#""ScheduledMaintenanceHostAway""#,
        ),
        (
            r#""ScheduledMaintenanceHostAway""#,
            r#""ScheduledMaintenanceHost""#,
        ),
    ] {
        let rename = format!("ALTER TABLE {name} RENAME TO {readable}");
        sqlx::query(sqlx::AssertSqlSafe(rename))
            .execute(&pool)
            .await?;
        if readable.contains("Away") {
            let unread = eval
                .evaluate_telemetry_response(monitor_id, Some("step-metrics"), &payload, now)
                .await;
            assert!(unread.is_err());
        }
    }

    // 1. While `web-01` is in `"Verifying"` maintenance, ONLY `web-02` opens an alert.
    let first = eval
        .evaluate_telemetry_response(monitor_id, Some("step-metrics"), &payload, now)
        .await?;
    assert_eq!(first.alerts_opened.len(), 1);
    let first_labels: Option<Value> =
        sqlx::query_scalar(r#"SELECT "seriesLabels" FROM "Alert" WHERE "_id" = $1"#)
            .bind(first.alerts_opened[0])
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        first_labels
            .as_ref()
            .and_then(|v| v.get("resource.host.name"))
            .and_then(Value::as_str),
        Some("web-02")
    );

    // 2. End the maintenance event in Postgres and bump the exact shared generation key
    //    that `ou-workers/src/executors/scheduled_maintenance.rs` writes.
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "currentScheduledMaintenanceStateId" = $1 WHERE "_id" = $2"#,
    )
    .bind(ended_state)
    .bind(event_id)
    .execute(&pool)
    .await?;
    let gen_key = format!(
        "{MAINTENANCE_SUPPRESSION_NAMESPACE}-{}",
        project_id.to_string().to_ascii_lowercase()
    );
    shared_cache
        .set(
            &gen_key,
            "gen-after-end".to_string(),
            Duration::from_secs(60),
        )
        .await?;

    // 3. Re-evaluating immediately sees the generation bump and opens the alert for `web-01`.
    let second = eval
        .evaluate_telemetry_response(
            monitor_id,
            Some("step-metrics"),
            &payload,
            now + chrono::Duration::seconds(30),
        )
        .await?;
    assert_eq!(
        second.alerts_opened.len(),
        1,
        "expected web-01 alert to open immediately after maintenance ended and generation bumped"
    );
    let second_labels: Option<Value> =
        sqlx::query_scalar(r#"SELECT "seriesLabels" FROM "Alert" WHERE "_id" = $1"#)
            .bind(second.alerts_opened[0])
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        second_labels
            .as_ref()
            .and_then(|v| v.get("resource.host.name"))
            .and_then(Value::as_str),
        Some("web-01")
    );
    Ok(())
}

/// An event on a zone of an OpenStack cloud is about the hosts that the inventory has in the zone,
/// not about the whole cloud. Hosts that cannot be read are not hosts that nobody works on.
#[tokio::test]
async fn a_zone_under_maintenance_stands_for_its_hosts() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let project_id = Uuid::parse_str(PROJECT)?;
    let [ongoing, event, cloud] = [(); 3].map(|()| Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState"
           ("_id", "version", "projectId", "name", "slug", "color", "order", "isOngoingState", "isEndedState")
           VALUES ($1, 1, $2, 'Ongoing', 'ongoing', '#0000ff', 2, true, false),
                  ($3, 1, $2, 'Ended', 'ended', '#00ff00', 3, false, true)"#,
    )
    .bind(ongoing)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'openstack-prod', 'openstack-prod')"#,
    )
    .bind(cloud)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (host, zone) in [("compute-1", "az-1"), ("compute-2", "az-2")] {
        sqlx::query(
            r#"INSERT INTO "OpenStackResource" (
                   "_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
                   "hypervisorName", "regionName", "availabilityZone", "facts", "lastSeenAt"
               ) VALUES ($1, 1, $2, $3, 'Hypervisor', $4, $4, $4, 'RegionOne', $5, '{}', now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(cloud)
        .bind(host)
        .bind(zone)
        .execute(&pool)
        .await?;
    }
    let part = json!({
        "openStackCloudId": cloud,
        "kind": "AvailabilityZone",
        "name": "az-1",
        "regionName": "RegionOne"
    });
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId",
            "startsAt", "endsAt", "openStackParts")
           VALUES ($1, 1, $2, 'Zone upgrade', 'zone-upgrade', $3, now(), now() + interval '1 hour', $4)"#,
    )
    .bind(event)
    .bind(project_id)
    .bind(ongoing)
    .bind(json!([part]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceOpenStackCloud" ("scheduledMaintenanceId", "openStackCloudId")
           VALUES ($1, $2)"#,
    )
    .bind(event)
    .bind(cloud)
    .execute(&pool)
    .await?;

    let maintained = load_resources_under_ongoing_maintenance(&pool, project_id).await?;
    assert_eq!(maintained.open_stack_clouds, ResourceKeySet::default());
    let clouds = maintained.open_stack_parts;
    assert_eq!(clouds.len(), 1);
    assert_eq!(clouds[0].cloud_name.as_deref(), Some("openstack-prod"));
    assert_eq!(clouds[0].parts.len(), 1);
    assert_eq!(clouds[0].parts[0].host_names, ["compute-1"]);

    sqlx::query(r#"ALTER TABLE "OpenStackResource" RENAME TO "Away""#)
        .execute(&pool)
        .await?;
    let unread = load_resources_under_ongoing_maintenance(&pool, project_id).await;
    assert!(unread.is_err());
    Ok(())
}

#[tokio::test]
async fn maintenance_suppression_silences_whole_database_monitor_while_updating_status(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let (severity_id, created_alert_state_id) = seed_alert_states_and_severity(&pool).await?;
    let project_id = Uuid::parse_str(PROJECT).unwrap_or_default();

    let db_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DatabaseServer"
           ("_id", "version", "projectId", "name", "slug", "databaseIdentifier", "dbSystem")
           VALUES ($1, 1, $2, 'orders-db', 'orders-db', 'orders-db.internal:5432', 'postgresql')"#,
    )
    .bind(db_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let ongoing_state = Uuid::new_v4();
    let ended_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState"
           ("_id", "version", "projectId", "name", "slug", "color", "order", "isOngoingState", "isEndedState")
           VALUES ($1, 1, $2, 'Ongoing', 'ongoing', '#0000ff', 2, true, false),
                  ($3, 1, $2, 'Ended', 'ended', '#00ff00', 3, false, true)"#,
    )
    .bind(ongoing_state)
    .bind(project_id)
    .bind(ended_state)
    .execute(&pool)
    .await?;

    let event_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
           VALUES ($1, 1, $2, 'DB upgrade', 'db-upgrade', $3, $4, $5)"#,
    )
    .bind(event_id)
    .bind(project_id)
    .bind(ongoing_state)
    .bind(now - chrono::Duration::minutes(5))
    .bind(now + chrono::Duration::minutes(55))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceDatabaseServer" ("scheduledMaintenanceId", "databaseServerId")
           VALUES ($1, $2)"#,
    )
    .bind(event_id)
    .bind(db_id)
    .execute(&pool)
    .await?;

    let db_monitor_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": ONLINE,
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-db",
                    "metricMonitor": {
                        "metricViewConfig": {
                            "queryConfigs": [{
                                "metricAliasData": { "metricVariable": "conn" },
                                "metricQueryData": {
                                    "filterData": {
                                        "metricName": "db.client.connections.usage",
                                        "attributes": {
                                            "oneuptime.database.server.id": db_id.to_string()
                                        }
                                    }
                                }
                            }],
                            "formulaConfigs": []
                        }
                    },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-db-down",
                                    "name": "DB High Connections",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": OFFLINE,
                                    "createAlerts": true,
                                    "alerts": [{
                                        "id": "tpl-db-alert",
                                        "title": "DB High Connections",
                                        "description": "Connections > 90",
                                        "alertSeverityId": severity_id.to_string(),
                                        "autoResolveAlert": true
                                    }],
                                    "filters": [{
                                        "checkOn": "Metric Value",
                                        "filterType": "Greater Than",
                                        "value": 90,
                                        "metricMonitorOptions": { "metricAlias": "conn" }
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });

    let monitor_id = seed_monitor(
        &pool,
        &json!({ "monitorSteps": db_monitor_steps }),
        "Metrics",
    )
    .await?;
    let (store, state) = domain();
    store.insert_monitor(MonitorRecord {
        monitor_type: "Metrics".to_string(),
        ..monitor_record(monitor_id)
    });
    let eval = evaluator_with_alerts(
        &pool,
        Arc::new(CoreStatusWriter::new(state)),
        created_alert_state_id,
    )?;

    let payload = json!({
        "monitorId": monitor_id.to_string(),
        "monitorStepId": "step-db",
        "metricViewConfig": {
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "conn" },
                "metricQueryData": {
                    "filterData": {
                        "metricName": "db.client.connections.usage",
                        "attributes": { "oneuptime.database.server.id": db_id.to_string() }
                    }
                }
            }],
            "formulaConfigs": []
        },
        "metricResult": [{ "data": [{ "value": 99.0 }] }]
    });

    let outcome = eval
        .evaluate_telemetry_response(monitor_id, Some("step-db"), &payload, now)
        .await?;
    assert!(
        outcome.alerts_opened.is_empty(),
        "alert creation must be suppressed while named DatabaseServer is under maintenance"
    );
    assert_eq!(
        outcome.status_changed_to.as_deref(),
        Some(OFFLINE),
        "monitor status must still update normally during database maintenance"
    );

    // Once maintenance ends, re-evaluating MUST open the alert (proving suppression was real).
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "currentScheduledMaintenanceStateId" = $1 WHERE "_id" = $2"#,
    )
    .bind(ended_state)
    .bind(event_id)
    .execute(&pool)
    .await?;
    let after = eval
        .evaluate_telemetry_response(
            monitor_id,
            Some("step-db"),
            &payload,
            now + chrono::Duration::seconds(30),
        )
        .await?;
    assert_eq!(
        after.alerts_opened.len(),
        1,
        "alert must open once database maintenance ends"
    );
    Ok(())
}

/// Regression test for `#16622` (`R3-T8-13`):
/// A Metrics monitor reading `oneuptime.managed_device.check_in.age` must NOT auto-resolve
/// open alerts when a check window contains zero readings (MDM/Esper connection outage),
/// and MUST auto-resolve once readings return below threshold.
#[tokio::test]
async fn managed_device_check_in_silence_preserves_open_alert_until_readings_return() -> TestResult
{
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let (severity_id, created_alert_state_id) = seed_alert_states_and_severity(&pool).await?;
    let now = Utc::now();

    let mdm_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": { "_type": "ObjectID", "value": ONLINE },
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-mdm",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-stale-checkin",
                                    "name": "Device Stopped Checking In",
                                    "filterCondition": "All",
                                    "filters": [{
                                        "checkOn": "Metric Value",
                                        "metricMonitorOptions": { "metricAlias": "age" },
                                        "filterType": "Greater Than",
                                        "value": 60
                                    }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": { "_type": "ObjectID", "value": OFFLINE },
                                    "createAlerts": true,
                                    "alerts": [{
                                        "id": "alert-mdm-checkin",
                                        "title": "Managed device stopped checking in",
                                        "description": "No check-in for > 60 minutes",
                                        "alertSeverityId": severity_id.to_string(),
                                        "autoResolveAlert": true
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });

    let monitor_id = seed_monitor(&pool, &json!({ "monitorSteps": mdm_steps }), "Metrics").await?;
    let (store, state) = domain();
    store.insert_monitor(MonitorRecord {
        monitor_type: "Metrics".to_string(),
        ..monitor_record(monitor_id)
    });
    let eval = evaluator_with_alerts(
        &pool,
        Arc::new(CoreStatusWriter::new(state)),
        created_alert_state_id,
    )?;

    let view_config = json!({
        "queryConfigs": [{
            "metricAliasData": { "metricVariable": "age" },
            "metricQueryData": {
                "filterData": { "metricName": "oneuptime.managed_device.check_in.age" }
            }
        }],
        "formulaConfigs": []
    });

    // 1. Stale device reading (90 min > 60) -> opens alert and sets monitor OFFLINE.
    let stale_payload = json!({
        "monitorId": monitor_id.to_string(),
        "monitorStepId": "step-mdm",
        "metricViewConfig": view_config,
        "metricResult": [{ "alias": "age", "data": [{ "value": 90.0 }] }]
    });
    let opened = eval
        .evaluate_telemetry_response(monitor_id, Some("step-mdm"), &stale_payload, now)
        .await?;
    assert_eq!(opened.alerts_opened.len(), 1);
    assert_eq!(opened.status_changed_to.as_deref(), Some(OFFLINE));

    // 2. MDM connection outage (empty metricResult) -> silence is NOT recovery!
    let quiet_payload = json!({
        "monitorId": monitor_id.to_string(),
        "monitorStepId": "step-mdm",
        "metricViewConfig": view_config,
        "metricResult": [{ "alias": "age", "data": [] }]
    });
    let during_outage = eval
        .evaluate_telemetry_response(
            monitor_id,
            Some("step-mdm"),
            &quiet_payload,
            now + chrono::Duration::seconds(60),
        )
        .await?;
    assert!(
        during_outage.alerts_resolved.is_empty(),
        "open MDM alert must NOT auto-resolve during an empty reading window"
    );
    assert!(
        during_outage.status_changed_to.is_none(),
        "monitor status must stay unchanged during MDM connection silence"
    );

    // 3. Readings resume healthy (5 min <= 60) -> open alert auto-resolves and status returns to ONLINE.
    let recovered_payload = json!({
        "monitorId": monitor_id.to_string(),
        "monitorStepId": "step-mdm",
        "metricViewConfig": view_config,
        "metricResult": [{ "alias": "age", "data": [{ "value": 5.0 }] }]
    });
    let recovered = eval
        .evaluate_telemetry_response(
            monitor_id,
            Some("step-mdm"),
            &recovered_payload,
            now + chrono::Duration::seconds(120),
        )
        .await?;
    assert_eq!(
        recovered.alerts_resolved.len(),
        1,
        "open MDM alert must auto-resolve once fresh healthy readings return"
    );
    assert_eq!(recovered.status_changed_to.as_deref(), Some(ONLINE));
    Ok(())
}

/// When a step was checked and how long its answer took are kept beside the check, as Node keeps
/// them, so the Monitors list need not read the checks. A row that was written without them starts
/// with those of the checks it holds.
#[tokio::test]
async fn when_a_step_was_checked_and_how_long_it_took_stand_beside_the_check() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let monitor = seed_monitor(&pool, &json!({ "monitorSteps": {} }), "Website").await?;
    let probe = seed_probe(&pool, monitor, true).await?;
    let earlier = "2026-12-24T08:00:00.000Z";
    sqlx::query(r#"UPDATE "MonitorProbe" SET "lastMonitoringLog" = $1 WHERE "monitorId" = $2"#)
        .bind(json!({
            "home": { "monitoredAt": earlier, "responseTimeInMs": 31, "responseBody": "a page" }
        }))
        .bind(monitor)
        .execute(&pool)
        .await?;
    let now = Utc::now();
    for (step, check) in [
        (
            "shop",
            json!({ "isOnline": true, "responseTimeInMs": 12.5, "responseBody": "a page" }),
        ),
        ("cart", json!({ "isOnline": false })),
    ] {
        persist_probe_last_monitoring_log(&pool, monitor, probe, step, &check, now).await?;
    }
    let (kept, checks): (Value, Value) = sqlx::query_as(
        r#"SELECT "lastCheckTimes", "lastMonitoringLog" FROM "MonitorProbe" WHERE "monitorId" = $1"#,
    )
    .bind(monitor)
    .fetch_one(&pool)
    .await?;
    let at = &checks["shop"]["monitoredAt"];
    assert!(at.is_string(), "{checks}");
    assert_eq!(
        kept,
        json!({
            "home": { "monitoredAt": earlier, "responseTimeInMs": 31 },
            "shop": { "monitoredAt": at, "responseTimeInMs": 12.5 },
            "cart": { "monitoredAt": at, "responseTimeInMs": null },
        })
    );
    Ok(())
}

/// Regression test for #21658: when one assigned probe is active and another is disconnected
/// or disabled, an offline report from the inactive probe must go through probe agreement and
/// never flip the monitor's status alone.
#[tokio::test]
async fn one_active_probe_blocks_disconnected_or_disabled_probe_from_flipping_status() -> TestResult
{
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let row = node_monitor("website-default")?;
    let offline = node_verdict("offline", "Check if Website monitor is offline")?;
    let online = node_verdict("online200", "Check if Website monitor is online")?;
    let monitor_id = seed_monitor(&pool, &row, "Website").await?;
    let active_probe = seed_probe(&pool, monitor_id, true).await?;
    let disconnected_probe = seed_probe(&pool, monitor_id, true).await?;
    let disabled_probe = seed_probe(&pool, monitor_id, false).await?;

    sqlx::query(r#"UPDATE "Probe" SET "connectionStatus" = 'connected' WHERE "_id" = $1"#)
        .bind(active_probe)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "Probe" SET "connectionStatus" = 'disconnected' WHERE "_id" = $1"#)
        .bind(disconnected_probe)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "Probe" SET "connectionStatus" = 'connected' WHERE "_id" = $1"#)
        .bind(disabled_probe)
        .execute(&pool)
        .await?;

    let (store, state) = domain();
    store.upsert_monitor(monitor_record(monitor_id)).await?;
    let evaluator = evaluator(&pool, Arc::new(CoreStatusWriter::new(state)));
    let now = Utc
        .with_ymd_and_hms(2026, 12, 28, 12, 0, 0)
        .single()
        .ok_or("valid timestamp")?;

    // 1. Disconnected probe reports offline while the active probe has no result yet -> pending.
    let disc_offline = check(
        &row,
        monitor_id,
        disconnected_probe,
        &offline["probeResponse"],
    );
    let eval = evaluator
        .evaluate_probe_response(&disc_offline, now)
        .await?;
    assert_eq!(eval.status_changed_to, None);

    // 2. Disabled probe reports offline -> refused, as it checks the monitor no more.
    let dis_offline = check(&row, monitor_id, disabled_probe, &offline["probeResponse"]);
    let refused = evaluator.evaluate_probe_response(&dis_offline, now).await;
    assert!(matches!(
        refused,
        Err(EvaluationError::Refused(refusals::PROBE_NOT_ASSIGNED))
    ));

    // 3. Active probe reports online; disconnected probe reporting offline still cannot flip.
    let active_online = check(&row, monitor_id, active_probe, &online["probeResponse"]);
    let _ = evaluator
        .evaluate_probe_response(&active_online, now + chrono::Duration::seconds(10))
        .await?;
    let eval = evaluator
        .evaluate_probe_response(&disc_offline, now + chrono::Duration::seconds(20))
        .await?;
    assert_eq!(eval.status_changed_to, None);

    // 4. Active probe itself reporting offline flips immediately.
    let active_offline = check(&row, monitor_id, active_probe, &offline["probeResponse"]);
    let eval = evaluator
        .evaluate_probe_response(&active_offline, now + chrono::Duration::seconds(30))
        .await?;
    assert_eq!(eval.status_changed_to.as_deref(), Some(OFFLINE));
    Ok(())
}

/// What a probe finds does not count once it is switched off for the monitor: also when the others
/// are, and nobody is left who could disagree. It counts again once it is switched on.
#[tokio::test]
async fn a_probe_that_is_switched_off_has_no_say_in_the_status() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let row = node_monitor("website-default")?;
    let offline = node_verdict("offline", "Check if Website monitor is offline")?;
    let monitor_id = seed_monitor(&pool, &row, "Website").await?;
    let probe = seed_probe(&pool, monitor_id, false).await?;
    seed_probe(&pool, monitor_id, false).await?;
    let (store, state) = domain();
    store.upsert_monitor(monitor_record(monitor_id)).await?;
    let evaluator = evaluator(&pool, Arc::new(CoreStatusWriter::new(state)));
    let found = check(&row, monitor_id, probe, &offline["probeResponse"]);

    let refused = evaluator.evaluate_probe_response(&found, Utc::now()).await;
    assert!(
        matches!(
            refused,
            Err(EvaluationError::Refused(refusals::PROBE_NOT_ASSIGNED))
        ),
        "{refused:?}"
    );
    let kept: Option<Value> = sqlx::query_scalar(
        r#"SELECT "lastMonitoringLog" FROM "MonitorProbe" WHERE "probeId" = $1"#,
    )
    .bind(probe)
    .fetch_one(&pool)
    .await?;
    assert_eq!(kept, None);
    let events = store.list_monitor_timeline(&monitor_id.to_string()).await?;
    assert!(events.is_empty(), "{events:?}");

    sqlx::query(r#"UPDATE "MonitorProbe" SET "isEnabled" = true WHERE "probeId" = $1"#)
        .bind(probe)
        .execute(&pool)
        .await?;
    let counted = evaluator
        .evaluate_probe_response(&found, Utc::now())
        .await?;
    assert_eq!(counted.status_changed_to.as_deref(), Some(OFFLINE));
    Ok(())
}

/// A title may come to nothing when it is filled in, and then no incident opens: the next template
/// is filled in at once, from the same answer. Whoever shares the thread has a turn in between.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn others_go_on_while_many_titles_are_filled_in() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let mut row = node_monitor("website-default")?;
    let templates: Vec<Value> = (0..300)
        .map(|id| json!({ "id": id.to_string(), "title": "{{responseBody.none}}" }))
        .collect();
    let incidents = row.pointer_mut(
        "/monitorSteps/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray/0/value/incidents",
    );
    *incidents.ok_or("the incidents")? = json!(templates);
    let monitor_id = seed_monitor(&pool, &row, "Website").await?;
    let probe = seed_probe(&pool, monitor_id, true).await?;
    let (store, state) = domain();
    store.upsert_monitor(monitor_record(monitor_id)).await?;
    let evaluator = evaluator(&pool, Arc::new(CoreStatusWriter::new(state)));
    let mut answer = node_verdict("offline", "Check if Website monitor is offline")?;
    let body = json!({ "none": "", "values": vec![1; 100_000] });
    answer["probeResponse"]["responseBody"] = json!(body.to_string());
    let found = check(&row, monitor_id, probe, &answer["probeResponse"]);

    let evaluating = tokio::spawn(async move {
        let others = OtherWork::begin();
        tokio::task::yield_now().await;
        others.longest_wait();
        let evaluated = evaluator.evaluate_probe_response(&found, Utc::now()).await;
        tokio::task::yield_now().await;
        evaluated.map(|evaluation| (evaluation, others.longest_wait()))
    });
    let (evaluation, waited) = evaluating.await??;
    assert_eq!(evaluation.status_changed_to.as_deref(), Some(OFFLINE));
    assert!(evaluation.incidents_opened.is_empty());
    assert!(waited < Duration::from_millis(500), "{waited:?}");
    Ok(())
}

/// Regression test for #21660: NUL bytes in probe responses or root causes are stripped
/// before PostgreSQL writes `MonitorStatusTimeline.statusChangeLog` and `rootCause`.
#[tokio::test]
async fn nul_bytes_in_probe_response_do_not_fail_pg_status_change() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let row = node_monitor("website-default")?;
    let offline = node_verdict("offline", "Check if Website monitor is offline")?;
    let monitor_id = seed_monitor(&pool, &row, "Website").await?;
    sqlx::query(r#"UPDATE "Monitor" SET "keepResponseContent" = TRUE WHERE "_id" = $1"#)
        .bind(monitor_id)
        .execute(&pool)
        .await?;
    let probe = seed_probe(&pool, monitor_id, true).await?;

    let locks: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(64));
    let pg_store = Arc::new(ou_domain_core::PgCoreStore::new(pool.clone()));
    let resolver = Arc::new(InMemoryAuthResolver::new("nul-byte-test-secret"));
    let mut state =
        CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), resolver, pg_store);
    state.monitor_locks = locks;
    let evaluator = evaluator(&pool, Arc::new(CoreStatusWriter::new(Arc::new(state))));
    let now = Utc
        .with_ymd_and_hms(2026, 12, 28, 12, 5, 0)
        .single()
        .ok_or("valid timestamp")?;

    let mut payload = check(&row, monitor_id, probe, &offline["probeResponse"]);
    payload["responseBody"] = json!("prefix\0suffix");
    payload["failureCause"] = json!("bad\0gateway");
    payload["responseHeaders"] = json!({ "x-raw\0hdr": "val\0ue" });

    let eval = evaluator.evaluate_probe_response(&payload, now).await?;
    assert_eq!(eval.status_changed_to.as_deref(), Some(OFFLINE));

    let (log, cause): (Option<Value>, Option<String>) = sqlx::query_as(
        r#"SELECT "statusChangeLog", "rootCause" FROM "MonitorStatusTimeline"
           WHERE "monitorId" = $1 ORDER BY "startsAt" DESC LIMIT 1"#,
    )
    .bind(monitor_id)
    .fetch_one(&pool)
    .await?;
    assert!(log.is_some());
    let log_text = serde_json::to_string(&log)?;
    assert!(!log_text.contains("\\u0000"), "{log_text}");
    assert!(
        log_text.contains("prefix") && log_text.contains("suffix"),
        "{log_text}"
    );
    let cause_text = cause.unwrap_or_default();
    assert!(!cause_text.contains('\0'), "{cause_text}");
    assert!(
        cause_text.contains("bad") && cause_text.contains("gateway"),
        "{cause_text}"
    );
    Ok(())
}

/// Regression test for #21668: stale results targeting a changed destination or removed step
/// are dropped before updating `MonitorProbe.lastMonitoringLog` or monitor status, while a
/// check with no `monitorStepId` still evaluates against the first step.
#[tokio::test]
async fn changed_destination_and_removed_step_results_are_ignored() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    seed_project(&pool).await?;
    let mut row = node_monitor("website-default")?;
    let offline = node_verdict("offline", "Check if Website monitor is offline")?;
    row["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"]["monitorDestination"] =
        json!({ "_type": "URL", "value": "https://new.example.com/health" });
    let monitor_id = seed_monitor(&pool, &row, "Website").await?;
    let probe = seed_probe(&pool, monitor_id, true).await?;

    let (store, state) = domain();
    store.upsert_monitor(monitor_record(monitor_id)).await?;
    let evaluator = evaluator(&pool, Arc::new(CoreStatusWriter::new(state)));
    let now = Utc
        .with_ymd_and_hms(2026, 12, 28, 12, 10, 0)
        .single()
        .ok_or("valid timestamp")?;

    // 1. Stale result for the old URL must not flip status or touch lastMonitoringLog.
    let mut old_dest = check(&row, monitor_id, probe, &offline["probeResponse"]);
    old_dest["monitorDestination"] =
        json!({ "_type": "URL", "value": "https://old.example.com/health" });
    let eval = evaluator.evaluate_probe_response(&old_dest, now).await?;
    assert_eq!(eval.status_changed_to, None);
    let last_log: Option<Value> = sqlx::query_scalar(
        r#"SELECT "lastMonitoringLog" FROM "MonitorProbe" WHERE "monitorId" = $1"#,
    )
    .bind(monitor_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        last_log.is_none(),
        "stale destination must not overwrite lastMonitoringLog"
    );

    // 1b. Stale result for a removed monitorStepId must not flip status or touch lastMonitoringLog.
    let mut removed_step = check(&row, monitor_id, probe, &offline["probeResponse"]);
    removed_step["monitorStepId"] = json!(Uuid::new_v4().to_string());
    let eval = evaluator
        .evaluate_probe_response(&removed_step, now)
        .await?;
    assert_eq!(eval.status_changed_to, None);
    let last_log: Option<Value> = sqlx::query_scalar(
        r#"SELECT "lastMonitoringLog" FROM "MonitorProbe" WHERE "monitorId" = $1"#,
    )
    .bind(monitor_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        last_log.is_none(),
        "removed step must not overwrite lastMonitoringLog"
    );

    // 2. Secret-templated destination rejects old host and accepts current host.
    let mut secret_row = row.clone();
    secret_row["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"]
        ["monitorDestination"] = json!({
        "_type": "URL",
        "value": "https://new.example.com/v1?token={{monitorSecrets.API_TOKEN}}"
    });
    sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
        .bind(monitor_id)
        .bind(&secret_row["monitorSteps"])
        .execute(&pool)
        .await?;
    let mut stale_secret = check(&secret_row, monitor_id, probe, &offline["probeResponse"]);
    stale_secret["monitorDestination"] =
        json!({ "_type": "URL", "value": "https://old.example.com/v1?token=s3cr3t" });
    let eval = evaluator
        .evaluate_probe_response(&stale_secret, now)
        .await?;
    assert_eq!(eval.status_changed_to, None);

    let mut fresh_secret = check(&secret_row, monitor_id, probe, &offline["probeResponse"]);
    fresh_secret["monitorDestination"] =
        json!({ "_type": "URL", "value": "https://new.example.com/v1?token=s3cr3t" });
    let eval = evaluator
        .evaluate_probe_response(&fresh_secret, now)
        .await?;
    assert_eq!(eval.status_changed_to.as_deref(), Some(OFFLINE));

    // 3. Check without `monitorStepId` still falls back to the first step.
    let monitor_no_step = seed_monitor(&pool, &row, "Website").await?;
    store
        .upsert_monitor(monitor_record(monitor_no_step))
        .await?;
    let probe_no_step = seed_probe(&pool, monitor_no_step, true).await?;
    let mut missing_step = check(
        &row,
        monitor_no_step,
        probe_no_step,
        &offline["probeResponse"],
    );
    if let Some(obj) = missing_step.as_object_mut() {
        obj.remove("monitorStepId");
    }
    let eval = evaluator
        .evaluate_probe_response(&missing_step, now)
        .await?;
    assert_eq!(eval.status_changed_to.as_deref(), Some(OFFLINE));
    Ok(())
}
