//! A monitor whose probes disagree half and half (#17159): as on Node, the probe that was added
//! to it last decides which half is believed, whichever reports last.

use crate::complete_monitoring::{
    attach_probe, build_evaluator_and_store, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps,
};
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::MonitorStore;
use serde_json::json;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

#[tokio::test]
async fn the_probe_added_last_decides_when_the_probes_are_split() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let is_offline = json!([{ "checkOn": "Is Online", "filterType": "False" }]);
    let steps = single_criteria_steps("step", "down", &seeded, is_offline, None);

    // Who has to agree, what each probe sees in the order they were added, and the verdict.
    let splits: [(i32, &[bool], bool); 5] = [
        (1, &[true, false], false),
        (1, &[false, true], true),
        (2, &[true, true, false, false], false),
        (2, &[false, false, true, true], true),
        (2, &[true, false, false, true], true),
    ];
    for (agreement, sees_it_up, is_up) in splits {
        let monitor = seed_monitor(
            &pool,
            &store,
            &seeded,
            "API",
            steps.clone(),
            Some(agreement),
            true,
        )
        .await?;
        let mut probes = Vec::new();
        for (added, is_up) in (1..).zip(sees_it_up) {
            let probe =
                seed_probe_row(&pool, seeded.project_id, "Probe", "connected", false).await?;
            attach_probe(&pool, seeded.project_id, monitor, probe, true).await?;
            sqlx::query(
                r#"UPDATE "MonitorProbe" SET "createdAt" = now() - make_interval(days => 90 - $2)
                   WHERE "probeId" = $1"#,
            )
            .bind(probe)
            .bind(added)
            .execute(&pool)
            .await?;
            probes.push((probe, *is_up));
        }

        // Three rounds, the last of them reported in the other order.
        let mut reports = [probes.clone(), probes.clone(), probes.clone()];
        reports[2].reverse();
        let mut now = Utc::now();
        for (round, probes) in reports.iter().enumerate() {
            for (probe, is_online) in probes {
                now += Duration::seconds(5);
                let check = json!({
                    "monitorId": monitor, "probeId": probe, "monitorStepId": "step",
                    "isOnline": is_online,
                });
                evaluator.evaluate_probe_response(&check, now).await?;
            }
            let status = store.get_monitor(&monitor.to_string()).await?;
            let status = status.ok_or("the monitor")?.current_monitor_status_id;
            let open: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT i."_id" FROM "Incident" i
                   JOIN "IncidentMonitor" m ON m."incidentId" = i."_id"
                   JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
                   WHERE m."monitorId" = $1 AND NOT s."isResolvedState""#,
            )
            .bind(monitor)
            .fetch_all(&pool)
            .await?;
            let wanted = if is_up {
                seeded.online_status_id
            } else {
                seeded.offline_status_id
            };
            assert_eq!(
                (status, open.len()),
                (wanted.to_string(), usize::from(!is_up)),
                "{agreement} of {sees_it_up:?}, round {round}"
            );
        }
    }
    Ok(())
}
