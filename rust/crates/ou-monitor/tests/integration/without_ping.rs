//! Ping and IP monitors on a probe that cannot send pings (#17751). It connects to port 80 of the
//! host instead: a host that takes or refuses the connection is up, and silence says nothing of a
//! host that never answered there. The monitor's owners hear of it once no probe knows more.

use crate::complete_monitoring::{
    attach_probe, build_evaluator_and_store, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps, SeededProject,
};
use crate::wave3_monitor_turn2::RecordingLogWriter;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::{InMemoryCoreStore, MonitorStore};
use ou_monitor::evaluator::PgMonitorEvaluator;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// What a check heard of its host.
#[derive(Clone, Copy, Debug)]
enum Heard {
    /// The probe sends pings, and the host answers.
    Ping,
    /// The probe connects to port 80, and the host takes it.
    Accepted,
    Refused,
    Silence,
}
use Heard::{Accepted, Ping, Refused, Silence};

struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    seeded: SeededProject,
    store: Arc<InMemoryCoreStore>,
    evaluator: PgMonitorEvaluator,
    log: RecordingLogWriter,
    started: DateTime<Utc>,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        ou_testkit::trace_everything();
        let Some((db, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let seeded = seed_project_fixture(&pool).await?;
        let cache = Arc::new(LocalCacheBackend::new(100));
        let (evaluator, store) = build_evaluator_and_store(&pool, cache.clone())?;
        let log = RecordingLogWriter::default();
        let evaluator = evaluator
            .with_cache(cache)
            .with_monitor_log_writer(Arc::new(log.clone()));
        Ok(Some(Self {
            _db: db,
            pool,
            seeded,
            store,
            evaluator,
            log,
            started: Utc::now(),
        }))
    }

    /// A Ping monitor with these steps, each of which is down when its host is not online.
    async fn monitor(&self, steps: &[&str], probes: &[Uuid]) -> TestResult<Uuid> {
        let is_offline = json!([{ "checkOn": "Is Online", "filterType": "False" }]);
        let step =
            |id: &&str| single_criteria_steps(id, id, &self.seeded, is_offline.clone(), None);
        let written: Vec<Value> = steps.iter().map(step).collect();
        let mut all = written.first().ok_or("a step")?.clone();
        let list = "/value/monitorStepsInstanceArray";
        let each = written.iter().filter_map(|one| one.pointer(list)?.get(0));
        all["value"]["monitorStepsInstanceArray"] = each.cloned().collect();
        let monitor = seed_monitor(
            &self.pool,
            &self.store,
            &self.seeded,
            "Ping",
            all,
            None,
            true,
        )
        .await?;
        for probe in probes {
            attach_probe(&self.pool, self.seeded.project_id, monitor, *probe, true).await?;
        }
        Ok(monitor)
    }

    async fn probe(&self, name: &str) -> TestResult<Uuid> {
        let project = self.seeded.project_id;
        Ok(seed_probe_row(&self.pool, project, name, "connected", false).await?)
    }

    /// The probe reports what it heard of the step's host `minute` minutes after the start.
    async fn report(
        &self,
        minute: i64,
        (monitor, probe): (Uuid, Uuid),
        step: &str,
        heard: Heard,
    ) -> TestResult {
        let is_online = matches!(heard, Ping | Accepted);
        let mut check = json!({
            "monitorId": monitor, "probeId": probe, "monitorStepId": step,
            "monitorDestination": { "_type": "Hostname", "value": format!("{step}.example.com") },
            "isOnline": is_online,
        });
        if !matches!(heard, Ping) {
            check["pingFallback"] = json!({
                "port": 80, "cause": "no-icmp-on-probe", "reason": "It has no CAP_NET_RAW.",
            });
        }
        if !is_online {
            let (phase, code) = match heard {
                Refused => ("TCP Connection", "ECONNREFUSED"),
                _ => ("Request Timeout", "ETIMEDOUT"),
            };
            check["failureCause"] = json!(code);
            check["requestFailedDetails"] = json!({ "failedPhase": phase, "errorCode": code });
        }
        let now = self.started + Duration::minutes(minute);
        self.evaluator.evaluate_probe_response(&check, now).await?;
        Ok(())
    }

    /// Whether the monitor is up, how many incidents are open, and when it was first checked.
    async fn state(&self, monitor: Uuid) -> TestResult<(bool, i64, bool)> {
        let read = self.store.get_monitor(&monitor.to_string()).await?;
        let status = read.ok_or("the monitor")?.current_monitor_status_id;
        let open: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "Incident" i
               JOIN "IncidentMonitor" m ON m."incidentId" = i."_id"
               JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
               WHERE m."monitorId" = $1 AND NOT s."isResolvedState""#,
        )
        .bind(monitor)
        .fetch_one(&self.pool)
        .await?;
        let was_checked: bool = sqlx::query_scalar(
            r#"SELECT "firstMeasuredAt" IS NOT NULL FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&self.pool)
        .await?;
        let is_up = status == self.seeded.online_status_id.to_string();
        Ok((is_up, open, was_checked))
    }

    /// The last entry of the monitor's log.
    fn last_entry(&self) -> TestResult<String> {
        let entry = self.log.rows.lock().last().cloned().ok_or("an entry")?;
        Ok(entry["logBody"].as_str().ok_or("its text")?.to_string())
    }

    /// What was queued to be said of whether a probe can check a monitor, which is taken off.
    async fn said(&self) -> TestResult<Vec<Value>> {
        Ok(sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs"
               WHERE "payload"->>'jobName' = 'Monitor:SayWhetherAProbeCanCheck'
               RETURNING "payload"->'data'"#,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// The job wrote onto the monitor why no probe can check it, or took that back.
    async fn says(&self, monitor: Uuid, reason: Option<&str>) -> TestResult {
        sqlx::query(r#"UPDATE "Monitor" SET "noProbeCanCheckReason" = $2 WHERE "_id" = $1"#)
            .bind(monitor)
            .bind(reason)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn a_host_that_was_not_pinged_is_down_only_when_it_answered_before() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let probe = world.probe("Berlin").await?;
    for answers in [Accepted, Refused] {
        let monitor = world.monitor(&["router"], &[probe]).await?;
        for (minute, heard, is_up, open, was_checked, is_judged) in [
            // It answers pings, and drops what comes for port 80.
            (0, Silence, true, 0, false, false),
            (1, Silence, true, 0, false, false),
            (2, answers, true, 0, true, true),
            (3, Silence, false, 1, true, true),
            (4, Silence, false, 1, true, true),
            (5, answers, true, 0, true, true),
            // The probe has its pings back, and loses them again.
            (6, Ping, true, 0, true, true),
            (7, Silence, true, 0, true, false),
        ] {
            let at = format!("minute {minute}: {heard:?}, answers: {answers:?}");
            world
                .report(minute, (monitor, probe), "router", heard)
                .await?;
            assert_eq!(
                world.state(monitor).await?,
                (is_up, open, was_checked),
                "{at}"
            );
            let entry = world.last_entry()?;
            let why = "Not evaluated: the probe cannot send pings";
            assert_eq!(entry.contains(why), !is_judged, "{at}: {entry}");
        }
        assert!(world.said().await?.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn owners_hear_when_no_probe_knows_any_more_whether_a_host_is_up() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (berlin, paris) = (world.probe("Berlin").await?, world.probe("Paris").await?);
    let monitor = world.monitor(&["router"], &[berlin, paris]).await?;
    for minute in 0..=21 {
        world
            .report(minute, (monitor, berlin), "router", Silence)
            .await?;
        // Paris pings it, for as long as it runs.
        if minute <= 5 {
            world
                .report(minute, (monitor, paris), "router", Ping)
                .await?;
        }
        let said = world.said().await?;
        let expected = json!({ "monitorIds": [monitor], "reason": "It has no CAP_NET_RAW." });
        // Its next result was due by minute 6.
        let expected = if minute == 21 { vec![expected] } else { vec![] };
        assert_eq!(said, expected, "minute {minute}");
    }
    world.says(monitor, Some("It has no CAP_NET_RAW.")).await?;
    world
        .report(22, (monitor, berlin), "router", Silence)
        .await?;
    assert!(world.said().await?.is_empty(), "said already");
    world.report(22, (monitor, paris), "router", Ping).await?;
    assert_eq!(world.said().await?, [json!({ "monitorIds": [monitor] })]);
    world.says(monitor, None).await?;
    world
        .report(23, (monitor, berlin), "router", Silence)
        .await?;
    world.report(23, (monitor, paris), "router", Ping).await?;
    assert!(world.said().await?.is_empty());
    Ok(())
}

/// The reason a global probe gives is for the admins of the server, not for the projects it works
/// for. A monitor of two hosts says that one goes unchecked until both are heard of.
#[tokio::test]
async fn a_host_that_goes_unchecked_is_said_beside_one_that_answers() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let probe = world.probe("Global").await?;
    sqlx::query(r#"UPDATE "Probe" SET "isGlobalProbe" = TRUE WHERE "_id" = $1"#)
        .bind(probe)
        .execute(&world.pool)
        .await?;
    let monitor = world.monitor(&["router", "switch"], &[probe]).await?;
    let ids = (monitor, probe);
    let global = "It is a global probe: only the operator of this OneUptime server can give it back its pings.";
    for minute in 0..=15 {
        world.report(minute, ids, "router", Refused).await?;
        world.report(minute, ids, "switch", Silence).await?;
        let said = world.said().await?;
        let expected = json!({ "monitorIds": [monitor], "reason": global });
        let expected = if minute == 15 { vec![expected] } else { vec![] };
        assert_eq!(said, expected, "minute {minute}");
        let entry = world.last_entry()?;
        assert!(!entry.contains("CAP_NET_RAW"), "{entry}");
    }
    world.says(monitor, Some(global)).await?;
    world.report(16, ids, "router", Refused).await?;
    assert!(world.said().await?.is_empty(), "the switch goes unchecked");
    world.report(16, ids, "switch", Accepted).await?;
    assert_eq!(world.said().await?, [json!({ "monitorIds": [monitor] })]);
    Ok(())
}
