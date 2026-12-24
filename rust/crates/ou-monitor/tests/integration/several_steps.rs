//! A monitor with several steps has the worst status that the last check of any of its steps leads
//! to (#18229): the step that was checked last does not hide another one that fails.

use super::complete_monitoring::{
    attach_probe, build_evaluator_and_store, records_on, seed_monitor, seed_probe_row,
    seed_project_fixture, statuses_in, SeededProject,
};
use super::wave3_monitor_turn2::RecordingLogWriter;
use chrono::{DateTime, Duration, Utc};
use ou_cache::testing::each_server_cache;
use ou_cache::{CacheBackend, DistributedLock, LocalCacheBackend, ServerCache};
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::{InMemoryCoreStore, MonitorStore};
use ou_monitor::evaluator::{
    MonitorStatusWriter, PgMonitorEvaluator, StatusChange, LEFT_FOR_NEXT_CHECK,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// How long a step takes to answer when it is well, slow and down, and when it is neither well nor
/// slow: one that was down then waits until it is well.
const WELL: u32 = 100;
const BETWEEN: u32 = 450;
const SLOW: u32 = 600;
const DOWN: u32 = 950;

/// In minutes.
const HOURS: i64 = 60;
const DAYS: i64 = 24 * HOURS;

/// A website that is checked every minute at an address for each step.
struct Website {
    seeded: SeededProject,
    degraded: Uuid,
    store: Arc<InMemoryCoreStore>,
    evaluator: PgMonitorEvaluator,
    log: RecordingLogWriter,
    monitor: Uuid,
    probe: Uuid,
    started: DateTime<Utc>,
}

/// An evaluator as a server has it that has just started.
fn evaluator_of(
    pool: &PgPool,
    store: &Arc<InMemoryCoreStore>,
    cache: &Arc<dyn ServerCache>,
    log: &RecordingLogWriter,
) -> TestResult<PgMonitorEvaluator> {
    let lock = Arc::clone(cache) as Arc<dyn DistributedLock>;
    let statuses = Arc::new(statuses_in(store));
    let evaluator = PgMonitorEvaluator::new(pool.clone(), statuses, records_on(pool)?, lock);
    Ok(evaluator
        .with_cache(Arc::clone(cache) as Arc<dyn CacheBackend>)
        .with_monitor_log_writer(Arc::new(log.clone())))
}

impl Website {
    /// With `is_brought_back`, a criteria brings each step back; without, it comes back when it
    /// meets none.
    async fn with(
        pool: &PgPool,
        cache: &Arc<dyn ServerCache>,
        steps: &[&str],
        is_brought_back: bool,
    ) -> TestResult<Self> {
        let seeded = seed_project_fixture(pool).await?;
        let degraded = Uuid::new_v4();
        sqlx::query(r#"UPDATE "MonitorStatus" SET "priority" = 3 WHERE "_id" = $1"#)
            .bind(seeded.offline_status_id)
            .execute(pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                   "priority", "isOperationalState", "isOfflineState")
               VALUES ($1, 1, $2, 'Degraded', $3, '#ffff00', 2, FALSE, FALSE)"#,
        )
        .bind(degraded)
        .bind(seeded.project_id)
        .bind(format!("degraded-{degraded}"))
        .execute(pool)
        .await?;

        let criteria = |step: &str, is: &str, status: Uuid, filter_type: &str, value: u32| {
            json!({
                "_type": "MonitorCriteriaInstance",
                "value": {
                    "id": format!("{step}-{is}"), "name": format!("{step} is {is}"),
                    "description": "", "filterCondition": "All",
                    "filters": [{
                        "checkOn": "Response Time (in ms)", "filterType": filter_type,
                        "value": value,
                    }],
                    "changeMonitorStatus": true, "monitorStatusId": status,
                    "createIncidents": false, "incidents": [],
                    "createAlerts": false, "alerts": [],
                },
            })
        };
        let step = |id: &str| {
            let mut all = vec![
                criteria(id, "down", seeded.offline_status_id, "Greater Than", 900),
                criteria(id, "slow", degraded, "Greater Than", 500),
            ];
            if is_brought_back {
                let online = seeded.online_status_id;
                all.push(criteria(id, "well", online, "Less Than", 400));
            }
            json!({
                "_type": "MonitorStep",
                "value": {
                    "id": id,
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": { "monitorCriteriaInstanceArray": all },
                    },
                },
            })
        };
        let steps: Vec<Value> = steps.iter().copied().map(step).collect();
        let steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": seeded.online_status_id,
                "monitorStepsInstanceArray": steps,
            },
        });
        let lock = Arc::clone(cache) as Arc<dyn DistributedLock>;
        let (_, store) = build_evaluator_and_store(pool, lock)?;
        let monitor = seed_monitor(pool, &store, &seeded, "Website", steps, None, true).await?;
        let probe = seed_probe_row(pool, seeded.project_id, "Probe", "connected", false).await?;
        attach_probe(pool, seeded.project_id, monitor, probe, true).await?;
        let log = RecordingLogWriter::default();
        Ok(Self {
            evaluator: evaluator_of(pool, &store, cache, &log)?,
            seeded,
            degraded,
            store,
            log,
            monitor,
            probe,
            started: Utc::now(),
        })
    }

    fn name_of(&self, status: &str) -> TestResult<&'static str> {
        let named = [
            (self.seeded.online_status_id, "Online"),
            (self.degraded, "Degraded"),
            (self.seeded.offline_status_id, "Offline"),
        ];
        let named = named.iter().find(|(id, _)| id.to_string() == status);
        Ok(named.ok_or("a status of the project")?.1)
    }

    /// The monitor's status once `step` has answered after `milliseconds`, some minutes after the
    /// test began.
    async fn after(&self, minutes: i64, step: &str, milliseconds: u32) -> TestResult<&'static str> {
        let check = json!({
            "monitorId": self.monitor, "probeId": self.probe, "monitorStepId": step,
            "isOnline": true, "responseTimeInMs": milliseconds,
        });
        let now = self.started + Duration::minutes(minutes);
        self.evaluator.evaluate_probe_response(&check, now).await?;
        let monitor = self.store.get_monitor(&self.monitor.to_string()).await?;
        self.name_of(&monitor.ok_or("the monitor")?.current_monitor_status_id)
    }

    /// Every status the monitor had since, and why it has the last one.
    async fn statuses(&self) -> TestResult<(Vec<&'static str>, String)> {
        let timeline = self
            .store
            .list_monitor_timeline(&self.monitor.to_string())
            .await?;
        let names = timeline
            .iter()
            .map(|one| self.name_of(&one.monitor_status_id));
        let names = names.collect::<TestResult<Vec<_>>>()?;
        let why = timeline.last().and_then(|one| one.root_cause.clone());
        Ok((names, why.ok_or("a cause")?))
    }

    /// What the log of the last check says the monitor keeps its status for.
    fn kept_for(&self) -> TestResult<Option<String>> {
        let rows = self.log.rows.lock();
        let body = rows.last().and_then(|row| row["logBody"].as_str());
        let body: Value = serde_json::from_str(body.ok_or("an entry in the log")?)?;
        let events = body["evaluationSummary"]["events"].as_array();
        let mut events = events.into_iter().flatten();
        let kept = events.find(|event| event["type"] == "monitor-status-kept");
        Ok(kept.and_then(|event| event["message"].as_str().map(str::to_string)))
    }

    /// Somebody gives the monitor back to operational.
    async fn given_back(&self, minutes: i64) -> TestResult {
        statuses_in(&self.store)
            .change_status(StatusChange {
                project_id: self.seeded.project_id.to_string(),
                monitor_id: self.monitor.to_string(),
                monitor_status_id: self.seeded.online_status_id.to_string(),
                is_operational: true,
                starts_at: self.started + Duration::minutes(minutes),
                root_cause: "By hand.".to_string(),
                is_owner_notified: true,
                status_change_log: None,
            })
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn a_step_that_is_well_does_not_hide_another_one_that_is_down() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    for cache in each_server_cache().await? {
        for (down, well, number) in [("one", "two", 1), ("two", "one", 2)] {
            for is_brought_back in [false, true] {
                let steps = ["one", "two"];
                let mut website = Website::with(&pool, &cache, &steps, is_brought_back).await?;
                assert_eq!(website.after(0, down, DOWN).await?, "Offline");
                assert_eq!(website.after(1, well, WELL).await?, "Offline");
                let kept_for = format!(
                    "The monitor keeps its status: it has the worst status of all its steps, and step {number} met \"{down} is down\" when it was last checked."
                );
                assert_eq!(website.kept_for()?, Some(kept_for));
                assert_eq!(website.after(2, down, DOWN).await?, "Offline");
                assert_eq!(website.kept_for()?, None);

                // The server starts again.
                website.evaluator = evaluator_of(&pool, &website.store, &cache, &website.log)?;
                assert_eq!(website.after(3, well, WELL).await?, "Offline");
                assert_eq!(website.after(4, down, WELL).await?, "Online");
                assert_eq!(website.after(5, well, WELL).await?, "Online");
                assert_eq!(website.statuses().await?.0, ["Offline", "Online"]);
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_monitor_has_the_worst_status_of_its_steps_in_the_order_of_the_project() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    for cache in each_server_cache().await? {
        let website = Website::with(&pool, &cache, &["one", "two"], false).await?;
        for (minutes, (step, milliseconds, status)) in (0..).zip([
            ("one", SLOW, "Degraded"),
            ("two", DOWN, "Offline"),
            ("one", SLOW, "Offline"),
            ("two", SLOW, "Degraded"),
            ("two", DOWN, "Offline"),
            ("two", WELL, "Degraded"),
        ]) {
            let after = website.after(minutes, step, milliseconds).await?;
            assert_eq!(after, status, "{step} after {minutes} minutes");
        }
        let (statuses, why) = website.statuses().await?;
        let expected = ["Degraded", "Offline", "Degraded", "Offline", "Degraded"];
        assert_eq!(statuses, expected);
        assert_eq!(why, "The step that was in a worse status is better now. The monitor takes the worst status of its other steps: step 1 met \"one is slow\" when it was last checked.");
        assert_eq!(website.after(6, "one", WELL).await?, "Online");
    }
    Ok(())
}

#[tokio::test]
async fn a_step_that_is_gone_or_no_longer_checked_holds_no_status() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    for cache in each_server_cache().await? {
        let steps = ["one", "two", "three"];
        let website = Website::with(&pool, &cache, &steps, false).await?;
        assert_eq!(website.after(0, "one", DOWN).await?, "Offline");
        assert_eq!(website.after(0, "two", WELL).await?, "Offline");
        sqlx::query(
            r#"UPDATE "Monitor"
               SET "monitorSteps" = "monitorSteps" #- '{value,monitorStepsInstanceArray,0}'
               WHERE "_id" = $1"#,
        )
        .bind(website.monitor)
        .execute(&pool)
        .await?;
        assert_eq!(website.after(1, "two", WELL).await?, "Online");

        // Each minute, then once a week.
        for (interval, still, no_longer) in [
            ("* * * * *", 2 * HOURS, 4 * HOURS),
            ("0 0 * * 0", 14 * DAYS, 22 * DAYS),
        ] {
            let website = Website::with(&pool, &cache, &steps, false).await?;
            sqlx::query(r#"UPDATE "Monitor" SET "monitoringInterval" = $2 WHERE "_id" = $1"#)
                .bind(website.monitor)
                .bind(interval)
                .execute(&pool)
                .await?;
            assert_eq!(website.after(0, "one", DOWN).await?, "Offline");
            let after = website.after(still, "two", WELL).await?;
            assert_eq!(after, "Offline", "{interval}");
            let after = website.after(no_longer, "two", WELL).await?;
            assert_eq!(after, "Online", "{interval}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_monitor_that_is_given_back_by_hand_waits_for_the_next_check_of_the_step() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    for cache in each_server_cache().await? {
        let website = Website::with(&pool, &cache, &["one", "two"], false).await?;
        assert_eq!(website.after(0, "one", DOWN).await?, "Offline");
        website.given_back(1).await?;
        assert_eq!(website.after(2, "two", WELL).await?, "Online");
        // Nor does the first step count again once the other one was down.
        assert_eq!(website.after(3, "two", DOWN).await?, "Offline");
        assert_eq!(website.after(4, "two", WELL).await?, "Online");

        assert_eq!(website.after(5, "one", DOWN).await?, "Offline");
        assert_eq!(website.after(6, "two", WELL).await?, "Offline");
    }
    Ok(())
}

#[tokio::test]
async fn a_step_waits_to_be_brought_back_only_when_it_was_down_itself() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    for cache in each_server_cache().await? {
        let website = Website::with(&pool, &cache, &["one", "two"], true).await?;
        for (minutes, (step, milliseconds, status)) in (0..).zip([
            ("two", WELL, "Online"),
            ("one", DOWN, "Offline"),
            // It never was down, so it is as good as well.
            ("two", BETWEEN, "Offline"),
            ("one", WELL, "Online"),
            ("two", DOWN, "Offline"),
            ("one", WELL, "Offline"),
            // Now it was.
            ("two", BETWEEN, "Offline"),
            ("one", WELL, "Offline"),
            ("two", WELL, "Online"),
        ]) {
            let after = website.after(minutes, step, milliseconds).await?;
            assert_eq!(after, status, "{step} after {minutes} minutes");
        }
    }
    Ok(())
}

/// A server that is killed leaves the next one what it has copied (#18722).
#[tokio::test]
async fn the_next_server_knows_which_step_is_down() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let copied = Arc::new(LocalCacheBackend::new(100).with_a_copy_of(LEFT_FOR_NEXT_CHECK));
    let cache = Arc::clone(&copied) as Arc<dyn ServerCache>;
    let mut website = Website::with(&pool, &cache, &["one", "two"], false).await?;
    assert_eq!(website.after(0, "one", DOWN).await?, "Offline");

    let next = LocalCacheBackend::new(100);
    next.take_back(copied.changed());
    let cache = Arc::new(next) as Arc<dyn ServerCache>;
    website.evaluator = evaluator_of(&pool, &website.store, &cache, &website.log)?;
    assert_eq!(website.after(1, "two", WELL).await?, "Offline");
    assert_eq!(website.after(2, "one", WELL).await?, "Online");
    Ok(())
}
