//! In which order a monitor says which rows it is after. ClickHouse works a condition out on the
//! rows that those before it leave: what is read fast and leaves most of them out comes first.

use crate::checks_at_once::clickhouse_that_notes;
use crate::complete_monitoring::{
    build_evaluator_and_store, seed_monitor, seed_project_fixture, single_criteria_steps,
};
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::telemetry_monitor::TelemetryMonitorEvaluator;
use serde_json::json;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// Of a day of spans few are calls to a model, and each is told by its attributes unless it says
/// so itself. Of a metric's points most are of other hosts than the one that is asked for.
#[tokio::test]
async fn the_attributes_of_a_row_are_read_last() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (clickhouse, sent) = clickhouse_that_notes(Duration::from_millis(50), "200 OK", "").await?;
    let clickhouse = clickhouse.writing_behind();
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let evaluator = evaluator.with_clickhouse(clickhouse.clone());
    let telemetry = TelemetryMonitorEvaluator::new(pool.clone(), clickhouse, evaluator);

    let of_a_model = json!({
        "telemetryServiceIds": ["3e9f5a3e-6c1e-4f0e-9a51-0d4f6f5f0a11"], "model": "model-1",
    });
    let of_a_host = json!({
        "rollingTime": "Past 5 Minutes", "hostIdentifier": "web-1",
        "metricViewConfig": { "queryConfigs": [{
            "metricAliasData": { "metricVariable": "a" },
            "metricQueryData": { "filterData": {
                "metricName": "system.cpu.utilization", "aggegationType": "Max",
                "attributes": { "state": "user" },
            } },
        }] },
    });
    for (kind, settings, check_on, asks, in_turn) in [
        (
            monitor_type::HOST,
            ("hostMonitor", of_a_host),
            "Metric Value",
            " WHERE TRUE",
            [
                "projectId = ",
                "time >= ",
                "aggregationTemporality",
                "attributes",
            ],
        ),
        (
            monitor_type::LLM,
            ("llmMonitor", of_a_model),
            "AI Answers",
            "isLlmSpan = 1",
            [
                "startTime < ",
                "primaryEntityId IN ",
                "llmRequestModel",
                "attributeKeys",
            ],
        ),
    ] {
        let any = json!([{
            "checkOn": check_on, "filterType": "Greater Than", "value": 0,
            "metricMonitorOptions": { "metricAlias": "a" },
        }]);
        let steps = single_criteria_steps("step", "any", &seeded, any, Some(settings));
        let monitor = seed_monitor(&pool, &store, &seeded, kind, steps, None, true).await?;
        sent.lock().clear();
        telemetry.evaluate_monitor(monitor, Utc::now()).await?;
        let counted = sent.lock().iter().find(|one| one.contains(asks)).cloned();
        let counted = counted.ok_or_else(|| format!("{kind}: nothing was counted"))?;
        let of_project = |conditions: &&str| conditions.contains("projectId = ");
        for conditions in counted.split(" WHERE ").skip(1).filter(of_project) {
            let places = in_turn.map(|part| conditions.find(part));
            assert!(
                places.iter().all(Option::is_some) && places.is_sorted(),
                "{kind}: {places:?} in {conditions}"
            );
        }
    }
    Ok(())
}
