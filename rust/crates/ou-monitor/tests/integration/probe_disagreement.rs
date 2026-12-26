//! A probe that fails what another probe of the same monitors passes: each check is counted as it
//! is judged, and the probe's page says so.

use crate::complete_monitoring::{
    attach_probe, build_evaluator_and_store, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps,
};
use chrono::{TimeDelta, Utc};
use ou_cache::{CacheBackend, CacheStructures, LocalCacheBackend};
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::probe_valkey::read_probe_self_checks;
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

#[tokio::test]
async fn a_probe_that_fails_what_another_passes_is_named_on_its_page() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let project = seeded.project_id;
    let memory = Arc::new(LocalCacheBackend::new(1_000));
    let cache: Arc<dyn CacheBackend> = memory.clone();
    let (evaluator, store) = build_evaluator_and_store(&pool, memory.clone())?;
    let evaluator = evaluator.with_cache(cache.clone());
    let is_offline = json!([{ "checkOn": "Is Online", "filterType": "False" }]);
    let steps = single_criteria_steps("step", "down", &seeded, is_offline, None);
    let berlin = seed_probe_row(&pool, project, "Berlin", "connected", false).await?;
    let paris = seed_probe_row(&pool, project, "Paris", "connected", false).await?;

    // Ten monitors of both. Two more are Paris's alone, for one of them Berlin is switched off.
    let mut monitors = Vec::new();
    for n in 0..12 {
        let monitor =
            seed_monitor(&pool, &store, &seeded, "API", steps.clone(), None, true).await?;
        attach_probe(&pool, project, monitor, paris, true).await?;
        if n != 10 {
            attach_probe(&pool, project, monitor, berlin, n < 10).await?;
        }
        monitors.push(monitor);
    }

    // Berlin passes every check, and Paris one of ten of those that Berlin makes too.
    let started = Utc::now();
    for minute in 0..2 {
        let now = started + TimeDelta::minutes(minute as i64);
        for (n, monitor) in monitors.iter().enumerate().rev() {
            for (probe, is_online) in [(berlin, true), (paris, n == minute || n >= 10)] {
                if n >= 10 && probe == berlin {
                    continue;
                }
                let check = json!({
                    "monitorId": monitor, "probeId": probe, "monitorStepId": "step",
                    "isOnline": is_online,
                });
                evaluator.evaluate_probe_response(&check, now).await?;
            }
        }
    }

    let says = async |probe: Uuid, minute: i64| -> Value {
        let at = (started + TimeDelta::minutes(minute)).timestamp_millis();
        let page = read_probe_self_checks(Some(&cache), &probe.to_string(), at).await;
        page["disagreement"].clone()
    };
    // The checks do not wait until they are counted.
    let since = Instant::now();
    while says(paris, 1).await["checkCount"] != 20 && since.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let failed = json!({
        "checkCount": 20, "failedCheckCount": 18, "monitorCount": 10, "failedPercent": 90,
    });
    assert_eq!(says(paris, 1).await, failed);
    assert_eq!(says(berlin, 1).await, Value::Null);
    assert_eq!(says(paris, 11).await, Value::Null, "ten minutes after");

    for (n, monitor) in monitors.iter().enumerate() {
        let key = format!("probe-agreement-up:{monitor}");
        let is_compared = !memory.hash_entries(&key).await?.is_empty();
        assert_eq!(is_compared, n < 10, "monitor {n}");
    }
    Ok(())
}
