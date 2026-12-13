//! A probe's check applied to its monitor against PostgreSQL: the monitor,
//! its probes and statuses read from rows written as Node writes them, the
//! verdict pinned to Node's (`fixtures/node_criteria_verdicts.json`), and the
//! status change written through ou-domain-core's status timeline.

use chrono::{TimeZone, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, InMemoryCoreStore, MonitorRecord, MonitorStore,
};
use ou_monitor::evaluator::{
    refusals, CoreStatusWriter, EvaluationError, PgMonitorEvaluator, PROBED_MONITOR_TYPES,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const NODE_VERDICTS: &str = include_str!("fixtures/node_criteria_verdicts.json");
const NODE_MONITORS: &str = include_str!("fixtures/node_claimed_monitors.json");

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

fn domain() -> (Arc<InMemoryCoreStore>, Arc<CoreDomainState>) {
    let store = Arc::new(InMemoryCoreStore::default());
    let resolver = Arc::new(InMemoryAuthResolver::new(concat!(
        "monitor",
        "-evaluator-",
        "test"
    )));
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store.clone(),
    ));
    (store, state)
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
    let evaluator = PgMonitorEvaluator::new(pool.clone(), Arc::new(writer));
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
    assert_eq!(evaluation.incidents_to_open.len(), 1);
    assert_eq!(
        evaluation.incidents_to_open[0]["title"],
        "Website monitor is offline"
    );
    assert!(evaluation.alerts_to_open.is_empty());
    let record = store
        .get_monitor(&monitor_id.to_string())
        .await?
        .ok_or("the monitor")?;
    assert_eq!(record.current_monitor_status_id, OFFLINE);
    let timeline = store.list_monitor_timeline(&monitor_id.to_string()).await?;
    assert_eq!(timeline.len(), 1);
    assert!(!timeline[0].is_operational);
    assert_eq!(timeline[0].starts_at_ms, now.timestamp_millis());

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
    assert!(evaluation.incidents_to_open.is_empty());
    let timeline = store.list_monitor_timeline(&monitor_id.to_string()).await?;
    assert_eq!(timeline.len(), 2);
    assert!(timeline[1].is_operational);

    // A check for a step the monitor no longer has changes nothing.
    let mut stale = check(&row, monitor_id, probe, &offline["probeResponse"]);
    stale["monitorStepId"] = json!(Uuid::new_v4().to_string());
    let evaluation = evaluator.evaluate_probe_response(&stale, now).await?;
    assert_eq!(evaluation.criteria_met_id, None);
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
    let evaluator = PgMonitorEvaluator::new(pool.clone(), Arc::new(CoreStatusWriter::new(state)));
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
        sqlx::query(&format!(
            r#"UPDATE "Monitor" SET "{column}" = true WHERE "_id" = $1"#
        ))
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
    let evaluator = PgMonitorEvaluator::new(pool.clone(), Arc::new(CoreStatusWriter::new(state)));
    let now = Utc::now();
    let offline = node_verdict("offline", "Check if Website monitor is offline")?;

    // Two probes: Node waits for them to agree, which is not ported.
    let monitor_id = seed_monitor(&pool, &row, "Website").await?;
    let probe = seed_probe(&pool, monitor_id, true).await?;
    seed_probe(&pool, monitor_id, true).await?;
    seed_probe(&pool, monitor_id, false).await?;
    let checked = check(&row, monitor_id, probe, &offline["probeResponse"]);
    let result = evaluator.evaluate_probe_response(&checked, now).await;
    assert!(
        matches!(result, Err(EvaluationError::NotJudged(_))),
        "{result:?}"
    );
    assert!(store
        .list_monitor_timeline(&monitor_id.to_string())
        .await?
        .is_empty());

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

    // The database gone: an error to retry.
    pool.close().await;
    let result = evaluator.evaluate_probe_response(&checked, now).await;
    assert!(
        matches!(result, Err(EvaluationError::Database(_))),
        "{result:?}"
    );
    Ok(())
}
