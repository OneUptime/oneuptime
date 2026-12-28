//! A monitor whose probes disagree. Half and half (#17159): as on Node, the probe that was added
//! to it last decides which half is believed, whichever reports last. On all but the status: they
//! set it, and nothing else. A probe that no longer checks the monitor disagrees with nobody.

use crate::complete_monitoring::{
    attach_probe, build_evaluator_and_store, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps,
};
use crate::wave3_monitor_turn2::RecordingLogWriter;
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::MonitorStore;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

async fn open_incidents(pool: &PgPool, monitor: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT i."_id" FROM "Incident" i
           JOIN "IncidentMonitor" m ON m."incidentId" = i."_id"
           JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
           WHERE m."monitorId" = $1 AND NOT s."isResolvedState""#,
    )
    .bind(monitor)
    .fetch_all(pool)
    .await
}

/// Where the steps of [`single_criteria_steps`] have their criteria.
const CRITERIA: &str =
    "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray";

/// With "Keep Response Content" off nothing of a page is in the monitor's logs and incidents. The
/// probes' last checks are kept whole for OneUptime itself, which judges them again when a
/// criteria has active hours or was changed: without the text no probe would ever have found it.
#[tokio::test]
async fn probes_agree_on_the_text_of_a_page_that_the_logs_do_not_keep() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let log = crate::wave3_monitor_turn2::RecordingLogWriter::default();
    let evaluator = evaluator.with_monitor_log_writer(Arc::new(log.clone()));
    let mut probes = Vec::new();
    for name in ["Berlin", "Paris"] {
        let project = seeded.project_id;
        probes.push(seed_probe_row(&pool, project, name, "connected", false).await?);
    }
    let looking_for = |text: &str| {
        let filters = json!([
            { "checkOn": "Response Body", "filterType": "Contains", "value": text },
            { "checkOn": "Response Header Value", "filterType": "Contains", "value": "degraded" },
        ]);
        single_criteria_steps("step", "down", &seeded, filters, None)
    };
    let mut with_active_hours = looking_for("Sold out");
    let criteria = with_active_hours.pointer_mut(CRITERIA);
    let criteria = criteria.and_then(serde_json::Value::as_array_mut);
    criteria.ok_or("the criteria")?.push(json!({ "value": {
        "id": "night", "name": "Offline at night", "filterCondition": "All",
        "filters": [{ "checkOn": "Is Online", "filterType": "False" }],
        "activeHoursTimezone": "UTC",
        "activeHours": { "days": [0, 1, 2, 3, 4, 5, 6], "from": "00:00", "to": "01:00" },
        "changeMonitorStatus": false, "createIncidents": false, "createAlerts": false,
    } }));

    // The criteria, what they are changed to once both probes have reported, and the incidents
    // that are open before that.
    for (steps, changed_to, open_before) in [
        (with_active_hours, None, 1),
        (looking_for("Closed"), Some(looking_for("Sold out")), 0),
    ] {
        let monitor = seed_monitor(&pool, &store, &seeded, "API", steps, None, false).await?;
        for probe in probes.iter().copied() {
            attach_probe(&pool, seeded.project_id, monitor, probe, true).await?;
        }
        // PostgreSQL takes no null character, wherever a site sends one.
        let check = |probe: Uuid| {
            json!({
                "monitorId": monitor, "probeId": probe, "monitorStepId": "step",
                "isOnline": true, "responseCode": 200,
                "responseBody": "Sold out\u{0}, Ada Example",
                "responseHeaders": { "x-status": "degraded", "x-\u{0}name": "Ada\u{0} Example" },
            })
        };
        let mut now = Utc::now();
        for (probe, open) in probes.iter().copied().zip([0, open_before]) {
            now += Duration::seconds(5);
            evaluator
                .evaluate_probe_response(&check(probe), now)
                .await?;
            assert_eq!(open_incidents(&pool, monitor).await?.len(), open);
        }
        if let Some(steps) = changed_to {
            sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
                .bind(monitor)
                .bind(steps)
                .execute(&pool)
                .await?;
            now += Duration::seconds(5);
            let check = check(probes[0]);
            evaluator.evaluate_probe_response(&check, now).await?;
        }
        assert_eq!(open_incidents(&pool, monitor).await?.len(), 1);
    }

    let logged = log.rows.lock().clone();
    assert!(!logged.is_empty());
    for entry in &logged {
        assert!(!entry.to_string().contains("Example"), "{entry}");
    }
    let quoting: Vec<String> = sqlx::query_scalar(
        r#"SELECT row_to_json(i)::text FROM "Incident" i WHERE row_to_json(i)::text LIKE '%Example%'"#,
    )
    .fetch_all(&pool)
    .await?;
    assert!(quoting.is_empty(), "{quoting:?}");
    Ok(())
}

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
            let open = open_incidents(&pool, monitor).await?;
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

/// A shop answers with errors, and once it does no more only one of its two probes finds it slow.
/// They no longer say the same, but neither says it is down.
#[tokio::test]
async fn probes_that_agree_on_the_status_alone_set_it() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let above = |check_on: &str, value: u32| json!([{ "checkOn": check_on, "filterType": "Greater Than", "value": value }]);
    let has_errors = above("Response Status Code", 499);
    let mut steps = single_criteria_steps("step", "down", &seeded, has_errors, None);
    let slow = json!({ "value": {
        "id": "slow", "name": "Slow", "filterCondition": "All",
        "filters": above("Response Time (in ms)", 1000),
        "changeMonitorStatus": false, "createIncidents": false, "createAlerts": false,
    } });
    let criteria = steps.pointer_mut(
        "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray",
    );
    let criteria = criteria.and_then(Value::as_array_mut);
    criteria.ok_or("the criteria")?.insert(0, slow);
    let monitor = seed_monitor(&pool, &store, &seeded, "API", steps, None, true).await?;
    let mut probes = Vec::new();
    for _ in 0..2 {
        let probe = seed_probe_row(&pool, seeded.project_id, "Probe", "connected", false).await?;
        attach_probe(&pool, seeded.project_id, monitor, probe, true).await?;
        probes.push(probe);
    }

    let (up, down) = (seeded.online_status_id, seeded.offline_status_id);
    let mut now = Utc::now();
    // What each probe reads, the status after both have reported, and the open incidents.
    for (codes, times, status, open) in [
        ([200, 200], [90, 90], up, 0),
        // They agree on nothing.
        ([200, 500], [90, 90], up, 0),
        // Both say it is down, and one of them that it is slow before that: nobody is paged yet.
        ([500, 500], [2000, 90], down, 0),
        ([500, 500], [90, 90], down, 1),
        // Nothing resolves until they agree on that, but the monitor is back.
        ([200, 200], [90, 2000], up, 1),
        ([200, 200], [90, 90], up, 0),
    ] {
        for (probe, (code, time)) in probes.iter().zip(codes.into_iter().zip(times)) {
            now += Duration::seconds(5);
            let check = json!({
                "monitorId": monitor, "probeId": probe, "monitorStepId": "step",
                "isOnline": true, "responseCode": code, "responseTimeInMs": time,
            });
            evaluator.evaluate_probe_response(&check, now).await?;
        }
        let read = store.get_monitor(&monitor.to_string()).await?;
        let read = read.ok_or("the monitor")?.current_monitor_status_id;
        let said = format!("{codes:?} in {times:?}");
        assert_eq!(read, status.to_string(), "{said}");
        assert_eq!(open_incidents(&pool, monitor).await?.len(), open, "{said}");
    }
    // It went down once, for what the criteria that says so found.
    let timeline = store.list_monitor_timeline(&monitor.to_string()).await?;
    let causes: Vec<&str> = timeline
        .iter()
        .filter(|event| event.monitor_status_id == down.to_string())
        .map(|event| event.root_cause.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert!(causes[0].contains("Response Status Code"), "{causes:?}");
    Ok(())
}

/// A probe without a browser, or one that cannot ping, is still turned on and connected, but has
/// no result any more. What it found before that, or that it found nothing yet, used to stand
/// against the other probe for ever: a shop that failed there opened nothing.
#[tokio::test]
async fn a_probe_that_cannot_check_a_monitor_any_more_takes_no_part() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let log = RecordingLogWriter::default();
    let evaluator = evaluator.with_monitor_log_writer(Arc::new(log.clone()));
    let fails = json!([{ "checkOn": "Error", "filterType": "Is Not Empty" }]);
    let steps = single_criteria_steps("step", "down", &seeded, fails, None);
    let mut probes = Vec::new();
    for name in ["Berlin", "Paris"] {
        let project = seeded.project_id;
        probes.push(seed_probe_row(&pool, project, name, "connected", false).await?);
    }
    let [berlin, paris] = probes[..] else {
        return Err("two probes".into());
    };
    let (up, down) = (seeded.online_status_id, seeded.offline_status_id);
    let empty_cart = Some("The cart is empty");
    let started = Utc::now();

    // It takes no check, or takes each and has no result for it.
    for takes_checks in [false, true] {
        let kind = "Synthetic Monitor";
        let steps = steps.clone();
        let monitor = seed_monitor(&pool, &store, &seeded, kind, steps, None, true).await?;
        for probe in probes.iter().copied() {
            attach_probe(&pool, seeded.project_id, monitor, probe, true).await?;
        }
        sqlx::query(r#"UPDATE "MonitorProbe" SET "createdAt" = $1"#)
            .bind(started)
            .execute(&pool)
            .await?;
        // At which minute Berlin checks and what its script says, whether Paris has a result
        // just before that, and then the status, the open incidents and whether the log says
        // that Paris is left out.
        for (minute, error, paris_has_a_result, status, open, is_left_out) in [
            // Paris has had the monitor for some minutes only.
            (1, empty_cart, false, up, 0, false),
            (14, empty_cart, false, up, 0, false),
            (16, empty_cart, false, down, 1, true),
            // Once it has a browser the two have to agree.
            (17, empty_cart, true, down, 1, false),
            (18, None, true, up, 0, false),
            (19, empty_cart, false, up, 0, false),
            // Its next result was due by minute 19.
            (33, empty_cart, false, up, 0, false),
            (35, empty_cart, false, down, 1, true),
            (36, None, false, up, 0, true),
            // The monitor was paused, so everybody is late: whoever is back first decides
            // nothing alone.
            (90, empty_cart, false, up, 0, false),
            (91, empty_cart, false, down, 1, true),
        ] {
            let now = started + Duration::minutes(minute);
            let check = |probe: Uuid, error: Option<&str>| {
                json!({
                    "monitorId": monitor, "probeId": probe, "monitorStepId": "step",
                    "syntheticMonitorResponse": [{
                        "browserType": "Chromium", "screenSizeType": "Desktop",
                        "scriptError": error, "executionTimeInMS": 900,
                    }],
                })
            };
            if paris_has_a_result {
                evaluator
                    .evaluate_probe_response(&check(paris, None), now)
                    .await?;
            } else if takes_checks {
                sqlx::query(
                    r#"UPDATE "MonitorProbe" SET "lastPingAt" = $2, "nextPingAt" = $3
                       WHERE "probeId" = $1"#,
                )
                .bind(paris)
                .bind(now)
                .bind(now + Duration::minutes(1))
                .execute(&pool)
                .await?;
            }
            evaluator
                .evaluate_probe_response(&check(berlin, error), now)
                .await?;

            let at = format!("minute {minute}, takes checks: {takes_checks}");
            let read = store.get_monitor(&monitor.to_string()).await?;
            let read = read.ok_or("the monitor")?.current_monitor_status_id;
            assert_eq!(read, status.to_string(), "{at}");
            assert_eq!(open_incidents(&pool, monitor).await?.len(), open, "{at}");
            let entry = log.rows.lock().last().map(|row| row["logBody"].clone());
            let entry = entry.ok_or("an entry in the log")?;
            let says = entry.as_str().ok_or("its text")?;
            let names_paris = says.contains(r#"\"Paris\" takes no part"#);
            assert_eq!(names_paris, is_left_out, "{at}: {says}");
        }
    }
    Ok(())
}
