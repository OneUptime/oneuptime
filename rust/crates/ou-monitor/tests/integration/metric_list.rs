//! What a check stores is in its project's list of metrics (`MetricType`), which the Metrics page
//! and every metric picker read.

use crate::complete_monitoring::{
    attach_probe, build_evaluator_and_store, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps,
};
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::history::InMemoryMonitorSeriesReader;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// The project's list: each metric with its description and its unit.
pub(super) async fn list_of_metrics(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<(String, String, String)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "name", COALESCE("description", '-'), COALESCE("unit", '-') FROM "MetricType"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "name""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
}

/// Issue #17346. A check that stores no new metric leaves the list alone: it does not even look
/// whether its metrics are still there.
#[tokio::test]
async fn what_a_check_stores_is_in_the_projects_list_of_metrics() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let lock = Arc::new(LocalCacheBackend::new(100));
    let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
    let evaluator = evaluator.with_series_reader(Arc::new(InMemoryMonitorSeriesReader::new()));
    let probe = seed_probe_row(&pool, seeded.project_id, "Office", "connected", false).await?;
    let is_down = json!([{ "checkOn": "Is Online", "filterType": "False" }]);
    let steps = single_criteria_steps("step", "down", &seeded, is_down, None);
    let website = seed_monitor(&pool, &store, &seeded, "Website", steps.clone(), None, true);
    let website = website.await?;
    let kind = "Custom JavaScript Code";
    let script = seed_monitor(&pool, &store, &seeded, kind, steps, None, true).await?;
    for monitor in [website, script] {
        attach_probe(&pool, seeded.project_id, monitor, probe, true).await?;
    }

    let online = (
        "oneuptime.monitor.online",
        "Is Online status for monitor",
        "",
    );
    let response_time = (
        "oneuptime.monitor.response.time",
        "Response Time (in ms) of this monitor",
        "ms",
    );
    let execution_time = (
        "oneuptime.monitor.execution.time",
        "Execution Time (in ms) of this monitor",
        "ms",
    );
    let queue = (
        "custom.monitor.queue.depth",
        "Custom metric: queue.depth",
        "",
    );
    let orders = ("custom.monitor.orders", "Custom metric: orders", "");
    let answered = json!({ "isOnline": true, "responseTimeInMs": 120 });
    let captured = |metrics: Value| {
        json!({ "customCodeMonitorResponse": { "executionTimeInMS": 40, "logMessages": [],
                                               "capturedMetrics": metrics } })
    };
    let one = captured(json!([{ "name": "queue.depth", "value": 7 }]));
    let two = captured(json!([
        { "name": "queue.depth", "value": 8 }, { "name": "orders", "value": 2 },
    ]));

    let mut at = Utc::now();
    for (monitor, answer, are_in_the_list) in [
        (website, &answered, vec![online, response_time]),
        (
            script,
            &one,
            vec![queue, execution_time, online, response_time],
        ),
        (website, &answered, vec![]),
        (script, &one, vec![]),
        (script, &two, vec![orders]),
    ] {
        let mut check = answer.clone();
        check["monitorId"] = json!(monitor);
        check["probeId"] = json!(probe);
        check["monitorStepId"] = json!("step");
        evaluator.evaluate_probe_response(&check, at).await?;
        let list = list_of_metrics(&pool, seeded.project_id).await?;
        let list: Vec<(&str, &str, &str)> = list
            .iter()
            .map(|(name, description, unit)| (name.as_str(), description.as_str(), unit.as_str()))
            .collect();
        assert_eq!(list, are_in_the_list, "{check}");
        at += ChronoDuration::minutes(1);
        if monitor == script {
            sqlx::query(r#"DELETE FROM "MetricType""#)
                .execute(&pool)
                .await?;
        }
    }
    Ok(())
}
