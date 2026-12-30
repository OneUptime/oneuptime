//! The workflows that wait for what OneUptime finds out about a project's data, against a real
//! PostgreSQL: when a check fails, a data product is late, two tables drift apart or a pipeline's
//! run fails, each starts once and is given what changed. A pass that finds nothing new starts
//! only one that watches what moves with every pass.

use crate::started_workflows::{add_workflow, emitter, names, started, ANY};
use crate::support::{
    at, check_read, daily_check, data_asset, data_check, data_store, database, project, run,
    RecordingWriter, TestResult,
};
use chrono::{Duration, Utc};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::{
    install_server_service, PgService, PgServiceConfig, SqlxPgExecutor, WorkflowTriggerEmitter,
};
use ou_domain_platform::data_observability::check_ingest::{record_check_results, IngestStore};
use ou_domain_platform::data_observability::product_check::check_all_products;
use ou_domain_platform::data_observability::reconciliation_compare::compare_all_reconciliations;
use ou_domain_platform::data_observability::trace_job_discovery::{
    ingest_trace_job_events, TraceJobEvent,
};
use ou_jobs::PgJobQueue;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// What started, by the name of its workflow, each with the fields it was told had changed.
type Started = TestResult<Vec<(String, Value)>>;

/// A server that starts the workflows of its one project, and a store that it watches.
struct Server {
    pool: PgPool,
    records: Arc<PgService>,
    writer: RecordingWriter,
    project: Uuid,
    store: Uuid,
    _postgres: ou_testkit::TestPgDatabase,
}

impl Server {
    /// The server, or none when no test PostgreSQL is configured.
    async fn start() -> TestResult<Option<Self>> {
        let Some((postgres, pool)) = database().await? else {
            return Ok(None);
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let (project_id, store) = (Uuid::new_v4(), Uuid::new_v4());
        project(&pool, project_id).await?;
        data_store(&pool, project_id, store).await?;
        let keep = |workflow_emitter: Option<Arc<dyn WorkflowTriggerEmitter>>| {
            let executor = SqlxPgExecutor::new(pool.clone(), None);
            let config = PgServiceConfig {
                workflow_emitter,
                ..PgServiceConfig::default()
            };
            Arc::new(PgService::new(Arc::new(executor), config))
        };
        let records = keep(Some(emitter(&pool, &keep(None))));
        install_server_service(Arc::clone(&records));
        Ok(Some(Self {
            pool,
            records,
            writer: RecordingWriter::default(),
            project: project_id,
            store,
            _postgres: postgres,
        }))
    }

    /// Workflows that start on an update of a `model`: one on any change, and one for each of the
    /// columns `watched`.
    async fn add_workflows(&self, model: &str, watched: &[&str]) -> TestResult {
        let trigger = format!("{model}-on-update");
        for column in watched.iter().copied().map(Some).chain([None]) {
            add_workflow(&self.pool, self.project, &trigger, column).await?;
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_check_that_fails_or_passes_again_starts_the_workflow_that_watches_its_health(
) -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let pool = &server.pool;
    let check = daily_check(pool, server.project, server.store).await?;
    let store = IngestStore {
        id: server.store,
        project_id: server.project,
        name: "Shop database".to_string(),
        kind: "PostgreSQL".to_string(),
    };
    let reads = async |value: f64| -> Started {
        let results = [check_read(check, value)];
        record_check_results(pool, &server.writer, &store, &results, Utc::now()).await?;
        Ok(started(pool).await?)
    };
    let watched = ["health", "lastValue", "name"];
    server.add_workflows("data-check", &watched).await?;
    // Its health is kept from here on. That it passes is not new.
    assert_eq!(names(&reads(42.0).await?), ["lastValue"]);

    // It fails while an alert of its monitor is open.
    for seed in [
        r##"INSERT INTO "AlertSeverity" ("version", "projectId", "name", "slug", "color", "order")
            SELECT 1, "_id", 'Critical', 'critical', '#ff0000', 1 FROM "Project""##,
        r##"INSERT INTO "AlertState" ("version", "projectId", "name", "color", "order",
                                      "isResolvedState")
            SELECT 1, "_id", state."name", '#ff0000', state."order", state."order" = 2
            FROM "Project", (VALUES ('Triggered', 1), ('Resolved', 2)) AS state ("name", "order")"##,
        r#"INSERT INTO "Alert" ("version", "projectId", "title", "monitorId", "alertSeverityId",
                                "currentAlertStateId")
           SELECT 1, checked."projectId", 'Orders', checked."monitorId", severity."_id", state."_id"
           FROM "DataCheck" checked, "AlertSeverity" severity, "AlertState" state
           WHERE state."name" = 'Triggered'"#,
    ] {
        run(pool, seed).await?;
    }
    let failing = reads(7.0).await?;
    assert_eq!(names(&failing), [ANY, "health", "lastValue"]);
    let fails = json!({ "health": "Failing", "healthRank": 0 });
    assert_eq!((&failing[0].1, &failing[1].1), (&fails, &fails));

    // It fails on, for another value.
    assert_eq!(names(&reads(6.0).await?), ["lastValue"]);

    let resolved = r#"UPDATE "Alert" SET "currentAlertStateId" =
                          (SELECT "_id" FROM "AlertState" WHERE "name" = 'Resolved')"#;
    run(pool, resolved).await?;
    let passing = reads(6.0).await?;
    assert_eq!(names(&passing), [ANY, "health"]);
    assert_eq!(passing[1].1["health"], "Passing");
    Ok(())
}

#[tokio::test]
async fn a_data_product_that_is_late_starts_the_workflow_that_watches_its_status() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let (pool, project) = (&server.pool, server.project);
    let (product, table) = (Uuid::new_v4(), Uuid::new_v4());
    let changed_at = Some(at("2026-11-03T11:00:00Z"));
    data_asset(pool, project, server.store, table, changed_at).await?;
    for seed in [
        format!(
            r#"INSERT INTO "DataProduct" ("_id", "version", "projectId", "name",
                                          "maxDataAgeInMinutes")
               VALUES ('{product}', 1, '{project}', 'Revenue', 120)"#
        ),
        format!(
            r#"INSERT INTO "DataProductDataAsset" ("dataProductId", "dataAssetId")
               VALUES ('{product}', '{table}')"#
        ),
    ] {
        run(pool, &seed).await?;
    }
    let looked_at = async |time: &str| -> Started {
        let retention = MonitorMetricRetention::new();
        check_all_products(pool, &server.writer, &retention, at(time)).await?;
        Ok(started(pool).await?)
    };
    looked_at("2026-11-03T12:00:00Z").await?;
    let watched = ["name", "status", "statusCheckedAt"];
    server.add_workflows("data-product", &watched).await?;

    let late = looked_at("2026-11-03T13:05:00Z").await?;
    assert_eq!(names(&late), [ANY, "status", "statusCheckedAt"]);
    for (name, changed) in &late {
        assert_eq!(changed["status"], "Late", "{name}: {changed}");
        assert_eq!(changed["lateTableCount"], 1, "{name}: {changed}");
    }

    // An hour later it is late still.
    let late = looked_at("2026-11-03T14:10:00Z").await?;
    assert_eq!(names(&late), ["statusCheckedAt"], "{late:?}");
    Ok(())
}

#[tokio::test]
async fn two_tables_that_drift_apart_start_the_workflow_that_watches_the_status() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let (pool, project) = (&server.pool, server.project);
    let [table, source, target] = [(); 3].map(|()| Uuid::new_v4());
    data_asset(pool, project, server.store, table, None).await?;
    for check in [source, target] {
        data_check(pool, project, table, check).await?;
    }
    let reconciliation = format!(
        r#"INSERT INTO "DataReconciliation" ("version", "projectId", "name", "toleranceType",
               "tolerance", "sourceMeasure", "targetMeasure", "sourceDataCheckId",
               "targetDataCheckId", "intervalInMinutes")
           VALUES (1, '{project}', 'Orders', 'Percent', 1, 'Row Count', 'Row Count', '{source}',
                   '{target}', 60)"#
    );
    run(pool, &reconciliation).await?;
    // Both are read at `time`, a thousand rows in the one and `copied` in the other.
    let compared = async |copied: u32, time: &str| -> Started {
        let read = format!(
            r#"UPDATE "DataCheck"
               SET "lastValue" = CASE "_id" WHEN '{source}' THEN 1000 ELSE {copied} END,
                   "lastRunAt" = '{time}', "lastRunStatus" = 'Ran'"#
        );
        run(pool, &read).await?;
        let (retention, now) = (
            MonitorMetricRetention::new(),
            at(time) + Duration::minutes(2),
        );
        compare_all_reconciliations(pool, &server.writer, &retention, now).await?;
        Ok(started(pool).await?)
    };
    compared(1000, "2026-11-04T10:00:00Z").await?;
    let watched = ["difference", "name", "status"];
    server
        .add_workflows("data-reconciliation", &watched)
        .await?;

    let drifted = compared(900, "2026-11-04T11:00:00Z").await?;
    assert_eq!(names(&drifted), [ANY, "difference", "status"]);
    for (name, changed) in &drifted {
        assert_eq!(changed["status"], "Drifted", "{name}: {changed}");
    }

    // They drift further.
    let drifted = compared(800, "2026-11-04T12:00:00Z").await?;
    assert_eq!(names(&drifted), ["difference"], "{drifted:?}");
    Ok(())
}

/// Every run takes a pipeline from running to complete, which only a workflow that watches the
/// state hears of. That a run ends in another way than the one before it is news.
#[tokio::test]
async fn a_job_found_in_traces_that_fails_starts_the_workflows_that_wait_for_it() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let pool = &server.pool;
    let ran = async |ends: &'static str, time: &str| -> Started {
        let run_id = Uuid::new_v4().to_string();
        let events = [("START", 0), (ends, 90)].map(|(event_type, seconds)| TraceJobEvent {
            event_type,
            event_time: at(time) + Duration::seconds(seconds),
            run_id: run_id.clone(),
            job_namespace: "jobs".to_string(),
            job_name: "nightly-export".to_string(),
            error_message: None,
            input_data_asset_ids: Vec::new(),
            output_data_asset_ids: Vec::new(),
            trace_id: None,
        });
        ingest_trace_job_events(
            pool,
            &server.records,
            &server.writer,
            &MonitorMetricRetention::new(),
            server.project,
            Vec::from(events),
        )
        .await?;
        Ok(started(pool).await?)
    };
    let state = "lastRunState";
    ran("COMPLETE", "2026-11-04T01:00:00Z").await?;
    server
        .add_workflows("data-pipeline", &["jobName", state])
        .await?;

    let completed = ran("COMPLETE", "2026-11-04T02:00:00Z").await?;
    assert_eq!(names(&completed), [state, state]);
    let failed = ran("FAIL", "2026-11-04T03:00:00Z").await?;
    assert_eq!(names(&failed), [ANY, state, state]);
    assert_eq!(failed[0].1[state], "FAIL");
    let failed = ran("FAIL", "2026-11-04T04:00:00Z").await?;
    assert_eq!(names(&failed), [state, state]);
    let completed = ran("COMPLETE", "2026-11-04T05:00:00Z").await?;
    assert_eq!(names(&completed), [ANY, state, state]);
    assert_eq!(completed[0].1[state], "COMPLETE");
    Ok(())
}
