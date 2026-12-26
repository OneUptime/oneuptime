//! Which results of a probe are judged, and which are old by the time it is their turn. The clock
//! of the probe says which one is the newest, and for minutes only once it was put back: what the
//! probe finds then is judged, whatever time its clock had shown (#17763).

use crate::complete_monitoring::{
    attach_probe, build_evaluator_and_store, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps, SeededProject,
};
use crate::logged::Logged;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::ingest_jobs::{IngestJob, ProbeCheckJob};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// A website that one probe checks in two steps, and that opens an incident while one is down.
struct Site {
    _database: TestPgDatabase,
    pool: PgPool,
    seeded: SeededProject,
    monitor_id: Uuid,
    probe_id: Uuid,
    job: ProbeCheckJob,
}

impl Site {
    async fn checked_by(probe: &str) -> Result<Option<Self>, TestError> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let seeded = seed_project_fixture(&pool).await?;
        let cache = Arc::new(LocalCacheBackend::new(100));
        let (evaluator, store) = build_evaluator_and_store(&pool, cache.clone())?;
        let step = |id: &str| {
            let is_down = json!([{ "checkOn": "Is Online", "filterType": "False" }]);
            single_criteria_steps(id, "is-down", &seeded, is_down, None)
        };
        let mut steps = step("step");
        let of_steps = "/value/monitorStepsInstanceArray";
        let second = step("second step").pointer_mut(of_steps).map(Value::take);
        if let (Some(Value::Array(steps)), Some(Value::Array(second))) =
            (steps.pointer_mut(of_steps), second)
        {
            steps.extend(second);
        }
        let monitor_id = seed_monitor(&pool, &store, &seeded, "Website", steps, None, true).await?;
        let probe_id = seed_probe_row(&pool, seeded.project_id, probe, "connected", false).await?;
        attach_probe(&pool, seeded.project_id, monitor_id, probe_id, true).await?;
        Ok(Some(Self {
            _database: database,
            pool,
            seeded,
            monitor_id,
            probe_id,
            job: ProbeCheckJob::new(evaluator.with_cache(cache)),
        }))
    }

    /// Judges what the probe found at a time by its own clock, once it had arrived at another by
    /// OneUptime's.
    async fn hear(
        &self,
        is_online: bool,
        found_at: DateTime<Utc>,
        arrived_at: DateTime<Utc>,
    ) -> TestResult {
        self.hear_of("step", is_online, found_at, arrived_at).await
    }

    async fn hear_of(
        &self,
        step: &str,
        is_online: bool,
        found_at: DateTime<Utc>,
        arrived_at: DateTime<Utc>,
    ) -> TestResult {
        let data = json!({
            "probeId": self.probe_id.to_string(),
            "ingestionTimestamp": arrived_at.to_rfc3339(),
            "probeMonitorResponse": {
                "projectId": self.seeded.project_id.to_string(),
                "monitorId": self.monitor_id.to_string(),
                "monitorStepId": step,
                "isOnline": is_online,
                "monitoredAt": found_at.to_rfc3339(),
            },
        });
        self.job.apply(&data).await?;
        Ok(())
    }

    async fn open_incidents(&self) -> Result<i64, TestError> {
        let open = sqlx::query_scalar(
            r#"SELECT count(*) FROM "Incident" incident
               JOIN "IncidentState" state ON state."_id" = incident."currentIncidentStateId"
               WHERE incident."projectId" = $1 AND NOT state."isResolvedState""#,
        )
        .bind(self.seeded.project_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(open)
    }
}

#[tokio::test]
async fn an_outage_opens_an_incident_once_the_clock_of_the_probe_was_put_right() -> TestResult {
    let Some(site) = Site::checked_by("Frankfurt").await? else {
        return Ok(());
    };
    let now = Utc::now();
    let minutes_ago = |minutes: i64| now - ChronoDuration::minutes(minutes);
    let two_hours = ChronoDuration::hours(2);
    site.hear(true, minutes_ago(3) + two_hours, minutes_ago(3))
        .await?;
    site.hear(true, minutes_ago(2) + two_hours, minutes_ago(2))
        .await?;

    // The clock is right again, and the site is down.
    site.hear(false, minutes_ago(1), minutes_ago(1)).await?;
    assert_eq!(site.open_incidents().await?, 1);

    // What the probe had found before is the old news now.
    site.hear(true, minutes_ago(2) + two_hours, minutes_ago(2))
        .await?;
    assert_eq!(site.open_incidents().await?, 1);
    site.hear(true, now, now).await?;
    assert_eq!(site.open_incidents().await?, 0);
    Ok(())
}

#[tokio::test]
async fn results_that_waited_never_put_a_monitor_back() -> TestResult {
    let Some(site) = Site::checked_by("Frankfurt").await? else {
        return Ok(());
    };
    let now = Utc::now();
    // Its clock is slow, as that of a machine without a time server is.
    let by_its_clock = now - ChronoDuration::minutes(17);
    site.hear(false, by_its_clock, now).await?;
    assert_eq!(site.open_incidents().await?, 1);
    for seconds in [30, 60, 90] {
        let before = ChronoDuration::seconds(seconds);
        // Waited in the queue behind the newest, and sent once more by the probe.
        site.hear(true, by_its_clock - before, now - before).await?;
        site.hear(true, by_its_clock - before, now).await?;
        assert_eq!(site.open_incidents().await?, 1, "{seconds}");
    }
    Ok(())
}

/// A probe keeps what it found while OneUptime was away (#17769).
#[tokio::test]
async fn what_a_probe_kept_for_hours_opens_its_incident_when_it_arrives() -> TestResult {
    let Some(site) = Site::checked_by("Frankfurt").await? else {
        return Ok(());
    };
    let now = Utc::now();
    let hours_ago = |hours: i64| now - ChronoDuration::hours(hours);
    // It is checked once a day.
    site.hear(true, hours_ago(27), hours_ago(27)).await?;
    site.hear(false, hours_ago(3), now).await?;
    assert_eq!(site.open_incidents().await?, 1);
    Ok(())
}

#[tokio::test]
async fn the_log_names_a_probe_whose_results_are_dropped_for_minutes() -> TestResult {
    let Some(site) = Site::checked_by("Frankfurt").await? else {
        return Ok(());
    };
    let (logged, _guard) = Logged::start();
    let now = Utc::now();
    let seconds_ago = |seconds: i64| now - ChronoDuration::seconds(seconds);
    // Its clock is put back by an hour after the first one.
    let an_hour = ChronoDuration::hours(1);
    site.hear(true, seconds_ago(310), seconds_ago(310)).await?;
    for (arrived, told) in [(190, 0), (60, 1), (30, 1)] {
        site.hear(false, seconds_ago(arrived) - an_hour, seconds_ago(arrived))
            .await?;
        assert_eq!(site.open_incidents().await?, 0, "{arrived}");
        let dropped = logged.with("The results that the probe \"Frankfurt\" sent");
        assert_eq!(dropped.len(), told, "{arrived}: {dropped:?}");
    }
    let dropped = logged.with("in the last 4 minutes were dropped");
    assert_eq!(dropped.len(), 1, "{:?}", logged.lines());

    // Five minutes after that first one they count again.
    site.hear(false, now - an_hour, now).await?;
    assert_eq!(site.open_incidents().await?, 1);
    Ok(())
}

/// A probe sends the results of all steps together, and they are judged in any order (#17796).
#[tokio::test]
async fn the_result_of_one_step_does_not_make_that_of_another_one_old() -> TestResult {
    let Some(site) = Site::checked_by("Frankfurt").await? else {
        return Ok(());
    };
    let now = Utc::now();
    let of_first = now - ChronoDuration::seconds(2);
    site.hear_of("second step", true, now, now).await?;
    site.hear_of("step", false, of_first, now).await?;
    assert_eq!(site.open_incidents().await?, 1);
    Ok(())
}
