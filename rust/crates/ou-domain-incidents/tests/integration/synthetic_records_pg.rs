//! What an incident and an alert that a Synthetic Monitor opens keep of its run (#18290): what the
//! page looked like, unless that is too large, and otherwise that it was left out.

use super::monitor_holds_pg::World;
use chrono::Utc;
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_domain_core::{CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::records::MonitorRecords;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The states and the severity an alert needs. The severity.
async fn alerts_of(world: &World) -> TestResult<Uuid> {
    for (order, name) in ["Created", "Acknowledged", "Resolved"]
        .into_iter()
        .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "AlertState"
                 ("version", "projectId", "name", "color", "order",
                  "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES (1, $1, $2, '#3b82f6', $3,
                       $2 = 'Created', $2 = 'Acknowledged', $2 = 'Resolved')"#,
        )
        .bind(world.project)
        .bind(name)
        .bind(i16::try_from(order)?)
        .execute(&world.pool)
        .await?;
    }
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "AlertSeverity" ("version", "projectId", "name", "slug", "color", "order")
           VALUES (1, $1, 'High', gen_random_uuid()::text, '#3b82f6', 1) RETURNING "_id""#,
    )
    .bind(world.project)
    .fetch_one(&world.pool)
    .await?)
}

/// A Synthetic Monitor that is down, with an incident and an alert, once its script fails, and a
/// probe that runs it.
async fn synthetic_monitor(world: &World, alert_severity: Uuid) -> TestResult<(Uuid, Uuid)> {
    let record = |severity: &str, id: Uuid| {
        json!([{
            "id": severity,
            "title": "Checkout fails",
            "description": "No order gets through.",
            severity: id,
        }])
    };
    let steps = json!({ "_type": "MonitorSteps", "value": {
        "defaultMonitorStatusId": world.operational,
        "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "step",
            "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [{ "_type": "MonitorCriteriaInstance", "value": {
                    "id": "fails",
                    "name": "The script fails",
                    "filterCondition": "All",
                    "filters": [{ "checkOn": "Error", "filterType": "Is Not Empty" }],
                    "changeMonitorStatus": true,
                    "monitorStatusId": world.down,
                    "createIncidents": true,
                    "incidents": record("incidentSeverityId", world.severity),
                    "createAlerts": true,
                    "alerts": record("alertSeverityId", alert_severity),
                } }],
            } },
        } }],
    } });
    let monitor = world.monitor("Checkout", world.operational).await?;
    sqlx::query(
        r#"UPDATE "Monitor" SET "monitorType" = 'Synthetic Monitor', "monitorSteps" = $2
           WHERE "_id" = $1"#,
    )
    .bind(monitor)
    .bind(steps)
    .execute(&world.pool)
    .await?;
    let probe: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe" ("version", "key", "name", "slug", "probeVersion", "isGlobalProbe")
           VALUES (1, $1, 'Probe', $1, '1.0.0', TRUE) RETURNING "_id""#,
    )
    .bind(format!("probe-{}", monitor.simple()))
    .fetch_one(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("version", "projectId", "probeId", "monitorId", "isEnabled")
           VALUES (1, $1, $2, $3, TRUE)"#,
    )
    .bind(world.project)
    .bind(probe)
    .bind(monitor)
    .execute(&world.pool)
    .await?;
    Ok((monitor, probe))
}

#[tokio::test]
async fn the_incident_and_the_alert_of_a_failed_run_show_what_the_page_looked_like() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    let alert_severity = alerts_of(&world).await?;
    let state = CoreDomainState::with_refusing_providers(
        CoreDomainConfig::default(),
        Arc::new(InMemoryAuthResolver::new("synthetic-records")),
        Arc::new(PgCoreStore::new(world.pool.clone())),
        world.locks.clone(),
        &EnvSource::new(),
    );
    let evaluator = PgMonitorEvaluator::new(
        world.pool.clone(),
        Arc::new(CoreStatusWriter::new(Arc::new(state))),
        MonitorRecords::new(world.pool.clone(), world.service.clone(), &EnvSource::new()),
        Arc::new(LocalCacheBackend::new(1_000)),
    );
    for (size, is_kept) in [(100 * 1024, true), (2 * 1024 * 1024, false)] {
        let (monitor, probe) = synthetic_monitor(&world, alert_severity).await?;
        let run = |browser: &str, error: Value, screenshots: Value| {
            json!({
                "browserType": browser,
                "screenSizeType": "Desktop",
                "scriptError": error,
                "logMessages": ["opened the page"],
                "screenshots": screenshots,
            })
        };
        let runs = json!([
            run(
                "Chromium",
                json!("No button"),
                json!({ "page": "a".repeat(size) })
            ),
            run("Firefox", Value::Null, Value::Null),
        ]);
        let check = json!({
            "monitorId": monitor,
            "probeId": probe,
            "monitorStepId": "step",
            "isOnline": true,
            "syntheticMonitorResponse": runs,
        });
        let opened = evaluator
            .evaluate_probe_response(&check, Utc::now())
            .await?;

        let mut runs_without = runs.clone();
        if let Some(first) = runs_without[0].as_object_mut() {
            first.remove("screenshots");
            first.insert("areScreenshotsOmitted".to_string(), json!(true));
        }
        let mut logs = Vec::new();
        for (table, ids) in [
            ("Incident", &opened.incidents_opened),
            ("Alert", &opened.alerts_opened),
        ] {
            assert_eq!(ids.len(), 1, "{table}, {size}");
            let (summary, log): (Value, Value) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "monitorSummary", "createdStateLog" FROM "{table}" WHERE "_id" = $1"#
            )))
            .bind(ids[0])
            .fetch_one(&world.pool)
            .await?;
            let kept = if is_kept { &runs } else { &runs_without };
            let shown = &summary["probeMonitorResponse"]["syntheticMonitorResponse"];
            assert!(shown == kept, "{table}, {size}");
            assert_eq!(
                summary.get("areScreenshotsOmitted"),
                (!is_kept).then_some(&json!(true)),
                "{table}, {size}"
            );
            logs.push(log);
        }
        logs.push(
            sqlx::query_scalar(
                r#"SELECT "statusChangeLog" FROM "MonitorStatusTimeline"
                   WHERE "monitorId" = $1 AND "monitorStatusId" = $2"#,
            )
            .bind(monitor)
            .bind(world.down)
            .fetch_one(&world.pool)
            .await?,
        );
        for log in logs {
            assert!(log["syntheticMonitorResponse"] == runs_without, "{size}");
            for mark in ["isResponseContentOmitted", "isEvidenceTruncated"] {
                assert_eq!(log.get(mark), None, "{size}");
            }
        }
    }
    Ok(())
}
