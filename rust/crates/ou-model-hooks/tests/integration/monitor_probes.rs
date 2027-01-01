//! A monitor says whether a probe checks it - "No probes are enabled on this monitor", or every
//! probe on it went away - and says it again whenever a probe is added to it, switched on or off
//! on it, or taken off it (Node's `MonitorProbeService` and `MonitorService`).
//!
//! What a probe's last check shows the people who may read it, and how it hears of a
//! "Test Monitor" run.

use chrono::{DateTime, Datelike, TimeDelta, Timelike, Utc, Weekday};
use ou_cache::CacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps};
use ou_model_hooks::monitoring_interval::next_probe_check_after;
use ou_model_hooks::probe_flags::{TELL_OWNERS_OF_GIVEN_MONITORS_JOB, TELL_OWNERS_OF_PROBES_JOB};
use ou_model_hooks::probe_pending_work::{feature, key_for, ProbePendingWork};
use serde_json::{json, Map, Value};
use sqlx::AssertSqlSafe;
use std::collections::BTreeSet;
use uuid::Uuid;

use super::support::{refusal, TestResult, World};

const ROW: &str = "MonitorProbe";

/// What a monitor says: that no probe is switched on for it, and that every one that is stopped
/// answering.
type Says = (bool, bool);
const CHECKED: Says = (false, false);
const NO_PROBE: Says = (true, false);
const ALL_GONE: Says = (false, true);

impl World {
    async fn add_monitor(&self, monitor_type: &str) -> TestResult<Uuid> {
        let slug = Uuid::new_v4().to_string();
        let status = json!({"name": slug, "slug": slug, "color": "#22c55e", "priority": 1});
        let status = self.insert("MonitorStatus", status).await?;
        let monitor = json!({
            "name": slug, "slug": slug, "monitorType": monitor_type,
            "currentMonitorStatusId": status,
        });
        self.insert("Monitor", monitor).await
    }

    async fn add_probe(&self, connection: &str, is_global: bool) -> TestResult<Uuid> {
        let slug = Uuid::new_v4().to_string();
        let mut probe = json!({
            "name": slug, "slug": slug, "key": slug, "probeVersion": "1.0.0",
            "connectionStatus": connection, "isGlobalProbe": is_global,
        });
        if is_global {
            probe["projectId"] = Value::Null;
        }
        self.insert("Probe", probe).await
    }

    /// Has `probe` check every new monitor of its project from now on.
    async fn add_to_new_monitors(&self, probe: Uuid) -> TestResult {
        let on_new_monitors = json!({"shouldAutoEnableProbeOnNewMonitors": true});
        let root = InteractionProps::root_no_hooks();
        self.update("Probe", &[probe], on_new_monitors, &root)
            .await?;
        Ok(())
    }

    /// The status every new monitor starts in.
    async fn add_first_status(&self) -> TestResult<Uuid> {
        let status = json!({
            "name": "Operational", "slug": "operational", "color": "#22c55e", "priority": 1,
            "isOperationalState": true,
        });
        self.insert("MonitorStatus", status).await
    }

    fn on(&self, monitor: Uuid, probe: Uuid) -> Value {
        json!({"projectId": self.project, "monitorId": monitor, "probeId": probe, "isEnabled": true})
    }

    async fn says(&self, monitor: Uuid) -> TestResult<Says> {
        let says = sqlx::query_as(
            r#"SELECT COALESCE("isNoProbeEnabledOnThisMonitor", false),
                      COALESCE("isAllProbesDisconnectedFromThisMonitor", false)
               FROM "Monitor" WHERE "_id" = $1"#,
        );
        Ok(says.bind(monitor).fetch_one(&self.pool).await?)
    }

    /// What the owners of the monitor are told of its probes, one job of the workers for each.
    async fn news(&self, monitor: Uuid) -> TestResult<Vec<String>> {
        let news = sqlx::query_scalar(
            r#"SELECT "payload"->'data'->>'news' FROM "ou_jobs"
               WHERE "payload"->>'jobName' = $1 AND "payload"->'data'->>'monitorId' = $2
               ORDER BY "id""#,
        );
        let news = news
            .bind(TELL_OWNERS_OF_PROBES_JOB)
            .bind(monitor.to_string());
        Ok(news.fetch_all(&self.pool).await?)
    }

    /// The monitors of the probe whose owners are told what it does for them, one list for each
    /// job of the workers.
    async fn told_of_monitors_of(&self, probe: Uuid) -> TestResult<Vec<Value>> {
        let told = sqlx::query_scalar(
            r#"SELECT "payload"->'data'->'monitorIds' FROM "ou_jobs"
               WHERE "payload"->>'jobName' = $1 AND "payload"->'data'->>'probeId' = $2
               ORDER BY "id""#,
        );
        let told = told
            .bind(TELL_OWNERS_OF_GIVEN_MONITORS_JOB)
            .bind(probe.to_string());
        Ok(told.fetch_all(&self.pool).await?)
    }
}

#[tokio::test]
async fn a_monitor_says_when_nobody_checks_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let monitor = world.add_monitor("Website").await?;
    let answering = world.add_probe("connected", false).await?;
    let gone = world.add_probe("disconnected", false).await?;

    // Its first probe stopped answering before it was added.
    let gone_row = world.create(ROW, world.on(monitor, gone), &owner).await?;
    assert_eq!(world.says(monitor).await?, ALL_GONE);
    let row = world
        .create(ROW, world.on(monitor, answering), &owner)
        .await?;
    assert_eq!(world.says(monitor).await?, CHECKED);

    // Only the probes switched on for the monitor count.
    let (off, on) = (json!({"isEnabled": false}), json!({"isEnabled": true}));
    world.update(ROW, &[row], off.clone(), &owner).await?;
    assert_eq!(world.says(monitor).await?, ALL_GONE);
    // With none left on, that is all there is to say.
    world.update(ROW, &[gone_row], off, &owner).await?;
    assert_eq!(world.says(monitor).await?, NO_PROBE);
    world.update(ROW, &[row, gone_row], on, &owner).await?;
    assert_eq!(world.says(monitor).await?, CHECKED);

    world.delete(ROW, &[row], &owner).await?;
    assert_eq!(world.says(monitor).await?, ALL_GONE);
    world.delete(ROW, &[gone_row], &owner).await?;
    assert_eq!(world.says(monitor).await?, NO_PROBE);

    // Its owners hear of each change, once.
    let told = [
        "NoneAnswers",
        "OneAnswers",
        "NoneAnswers",
        "NoneOn",
        "OneOn",
        "NoneAnswers",
        "NoneOn",
    ];
    assert_eq!(world.news(monitor).await?, told);
    Ok(())
}

/// A new monitor gets its probes one by one, and says what they do together. Without any, its
/// owners hear at once that nothing checks it.
#[tokio::test]
async fn a_new_monitor_says_whether_a_probe_checks_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    world.add_first_status().await?;
    let new_monitor = |name: &str| json!({"name": name, "monitorType": "Website"});

    let alone = world.create("Monitor", new_monitor("Shop"), &owner).await?;
    assert_eq!(world.says(alone).await?, NO_PROBE);
    assert_eq!(world.news(alone).await?, ["NoneOn"]);

    for connection in ["disconnected", "connected", "disconnected"] {
        let probe = world.add_probe(connection, false).await?;
        world.add_to_new_monitors(probe).await?;
    }
    let checked = world.create("Monitor", new_monitor("Blog"), &owner).await?;
    let rows: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "MonitorProbe" WHERE "monitorId" = $1"#)
            .bind(checked)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(rows, 3);
    assert_eq!(world.says(checked).await?, CHECKED);
    assert_eq!(world.news(checked).await?, [""; 0]);
    Ok(())
}

/// A copy of a monitor is made with the original's probes, each on or off as there, and with none
/// of those every new monitor starts with.
#[tokio::test]
async fn a_new_monitor_is_given_probes_that_are_switched_off() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    world.add_first_status().await?;
    let usual = world.add_probe("connected", false).await?;
    world.add_to_new_monitors(usual).await?;
    let on = world.add_probe("connected", false).await?;
    let off = world.add_probe("connected", false).await?;
    let other_project = world.add_project("Globex").await?;
    let of_another_project = world.add_probe("connected", false).await?;
    let moved = r#"UPDATE "Probe" SET "projectId" = $1 WHERE "_id" = $2"#;
    sqlx::query(moved)
        .bind(other_project)
        .bind(of_another_project)
        .execute(&world.pool)
        .await?;

    for (picked, given, says) in [
        // Of a probe named in both lists, the one that has it on is right.
        (
            json!({"probes": [on], "probesTurnedOff": [off, on, of_another_project]}),
            vec![(on, true), (off, false)],
            CHECKED,
        ),
        (
            json!({"probes": [], "probesTurnedOff": [off]}),
            vec![(off, false)],
            NO_PROBE,
        ),
        (
            json!({"probesTurnedOff": [off]}),
            vec![(usual, true), (off, false)],
            CHECKED,
        ),
    ] {
        let row = json!({"name": "Shop", "monitorType": "Website"});
        let monitor = world
            .create_with("Monitor", row, picked.clone(), &owner)
            .await?;
        let probes: Vec<(Uuid, bool)> = sqlx::query_as(
            r#"SELECT "probeId", "isEnabled" FROM "MonitorProbe" WHERE "monitorId" = $1
               ORDER BY "isEnabled" DESC"#,
        )
        .bind(monitor)
        .fetch_all(&world.pool)
        .await?;
        assert_eq!(probes, given, "{picked}");
        assert_eq!(world.says(monitor).await?, says, "{picked}");
    }
    Ok(())
}

/// A new monitor starts with the global probes and its project's own, and is given none of another
/// project by name either. A probe that has a project is that project's, whatever it is marked as.
#[tokio::test]
async fn a_new_monitor_is_given_no_probe_of_another_project() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    world.add_first_status().await?;
    let other_project = world.add_project("Globex").await?;
    let global = world.add_probe("connected", true).await?;
    let ours = world.add_probe("connected", false).await?;
    let theirs = world.add_probe("connected", false).await?;
    for probe in [global, ours, theirs] {
        world.add_to_new_monitors(probe).await?;
    }
    for (probe, project) in [(ours, world.project), (theirs, other_project)] {
        sqlx::query(
            r#"UPDATE "Probe" SET "projectId" = $1, "isGlobalProbe" = true WHERE "_id" = $2"#,
        )
        .bind(project)
        .bind(probe)
        .execute(&world.pool)
        .await?;
    }

    for picked in [json!({}), json!({"probes": [theirs, global, ours]})] {
        let row = json!({"name": "Shop", "monitorType": "Website"});
        let monitor = world
            .create_with("Monitor", row, picked.clone(), &owner)
            .await?;
        let probes: Vec<Uuid> =
            sqlx::query_scalar(r#"SELECT "probeId" FROM "MonitorProbe" WHERE "monitorId" = $1"#)
                .bind(monitor)
                .fetch_all(&world.pool)
                .await?;
        assert_eq!(
            probes.into_iter().collect::<BTreeSet<_>>(),
            BTreeSet::from([global, ours]),
            "{picked}"
        );
    }
    Ok(())
}

/// A probe that is deleted is gone from the monitors it checked: one that has no other says so.
#[tokio::test]
async fn a_monitor_whose_only_probe_is_deleted_says_that_nothing_checks_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let probe = world.add_probe("connected", false).await?;
    let another = world.add_probe("connected", false).await?;
    let (alone, shared) = (
        world.add_monitor("Ping").await?,
        world.add_monitor("Ping").await?,
    );
    for (monitor, probe) in [(alone, probe), (shared, probe), (shared, another)] {
        world.create(ROW, world.on(monitor, probe), &owner).await?;
    }
    world.delete("Probe", &[probe], &owner).await?;
    assert_eq!(world.says(alone).await?, NO_PROBE);
    assert_eq!(world.news(alone).await?, ["NoneOn"]);
    assert_eq!(world.says(shared).await?, CHECKED);
    assert_eq!(world.news(shared).await?, [""; 0]);
    Ok(())
}

/// One request takes the probe off several monitors: each of them says so, and no other.
#[tokio::test]
async fn every_monitor_of_a_bulk_change_says_it_again() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let probe = world.add_probe("connected", false).await?;
    let mut monitors = Vec::new();
    let mut rows = Vec::new();
    for _ in 0..3 {
        let monitor = world.add_monitor("Ping").await?;
        let row = world.create(ROW, world.on(monitor, probe), &owner).await?;
        monitors.push(monitor);
        rows.push(row);
    }
    let written = json!({"isEnabled": false});
    world.update(ROW, &rows[..2], written, &owner).await?;
    for (monitor, says) in monitors.iter().zip([NO_PROBE, NO_PROBE, CHECKED]) {
        assert_eq!(world.says(*monitor).await?, says);
    }
    let written = json!({"isEnabled": true});
    world.update(ROW, &rows[..2], written, &owner).await?;
    world.delete(ROW, &rows[1..], &owner).await?;
    for (monitor, says) in monitors.iter().zip([CHECKED, NO_PROBE, NO_PROBE]) {
        assert_eq!(world.says(*monitor).await?, says);
    }

    // Each time one says something else is an update of that monitor, which its open pages and
    // its workflows hear of: off and on again, off, on again and taken off, and taken off.
    let updates = world.audit.updates();
    let times_told = monitors.iter().map(|monitor| {
        let told = updates.iter().filter(|update| {
            update.event.table_name == "Monitor" && update.event.record_id == monitor.to_string()
        });
        told.count()
    });
    assert_eq!(times_told.collect::<Vec<_>>(), [2, 3, 1]);
    Ok(())
}

/// Where no probe checks a monitor of its type, a probe says nothing about it.
#[tokio::test]
async fn a_monitor_no_probe_can_check_says_nothing_of_probes() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitor = world.add_monitor("Server").await?;
    let probe = world.add_probe("disconnected", false).await?;
    let row = world.insert(ROW, world.on(monitor, probe)).await?;
    world.delete(ROW, &[row], &world.as_owner()).await?;
    assert_eq!(world.says(monitor).await?, CHECKED);
    Ok(())
}

impl World {
    /// Gives `monitor` the interval `cron`, as the project's owner.
    async fn check_every(&self, monitor: Uuid, cron: &str) -> Result<u64, ou_db_pg::DbError> {
        let interval = json!({"monitoringInterval": cron});
        let owner = self.as_owner();
        self.update("Monitor", &[monitor], interval, &owner).await
    }

    /// The interval of `monitor`, and when `column` of the row `id` of `table` has its next check.
    async fn next_check(
        &self,
        monitor: Uuid,
        (table, column, id): (&str, &str, Uuid),
    ) -> TestResult<(Value, DateTime<Utc>)> {
        let interval = self.row("Monitor", monitor).await?["monitoringInterval"].clone();
        let next = self.row(table, id).await?[column].clone();
        Ok((interval, serde_json::from_value(next)?))
    }
}

/// A new interval counts from the change: it is saved together with the time of the next check,
/// which a probe makes or, where the monitor reads telemetry, the server. While that time cannot
/// be written, the monitor keeps its interval, and who changes it is told (#18868).
#[tokio::test]
async fn a_new_interval_is_saved_only_together_with_the_next_check() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (website, logs) = (
        world.add_monitor("Website").await?,
        world.add_monitor("Logs").await?,
    );
    let probe = world.add_probe("connected", false).await?;
    let row = world
        .create(ROW, world.on(website, probe), &world.as_owner())
        .await?;
    let (weekly, every_minute) = ("0 0 * * 0", "* * * * *");
    let in_six_days = Utc::now() + TimeDelta::days(6);
    for (monitor, check) in [
        (website, (ROW, "nextPingAt", row)),
        (logs, ("Monitor", "telemetryMonitorNextMonitorAt", logs)),
    ] {
        let (table, column, id) = check;
        world.check_every(monitor, weekly).await?;
        let far_off = format!(r#"UPDATE "{table}" SET "{column}" = $1 WHERE "_id" = $2"#);
        sqlx::query(AssertSqlSafe(far_off))
            .bind(in_six_days)
            .bind(id)
            .execute(&world.pool)
            .await?;
        for statement in [
            format!(
                "CREATE FUNCTION refuse_{table}() RETURNS trigger LANGUAGE plpgsql AS $$ \
                 BEGIN RAISE EXCEPTION 'not now'; END; $$"
            ),
            format!(
                r#"CREATE TRIGGER refuse BEFORE UPDATE OF "{column}" ON "{table}"
                   FOR EACH ROW EXECUTE FUNCTION refuse_{table}()"#
            ),
        ] {
            sqlx::query(AssertSqlSafe(statement))
                .execute(&world.pool)
                .await?;
        }

        match world.check_every(monitor, every_minute).await {
            Err(ou_db_pg::DbError::ServiceUnavailable(why)) => {
                assert!(why.contains("still has its old interval"), "{why}");
            }
            other => return Err(format!("{table}: {other:?}").into()),
        }
        let (interval, next) = world.next_check(monitor, check).await?;
        assert_eq!(interval, weekly, "{table}");
        assert!(next > Utc::now() + TimeDelta::days(5), "{table}: {next}");

        let let_it = format!(r#"DROP TRIGGER refuse ON "{table}""#);
        sqlx::query(AssertSqlSafe(let_it))
            .execute(&world.pool)
            .await?;
        assert_eq!(world.check_every(monitor, every_minute).await?, 1);
        let (interval, next) = world.next_check(monitor, check).await?;
        assert_eq!(interval, every_minute, "{table}");
        assert!(next < Utc::now() + TimeDelta::minutes(3), "{table}: {next}");
    }

    // The probe hears that it is due sooner than it was told.
    let hint = world.cache.get(&key_for(&probe.to_string())).await?;
    let hint = hint.as_deref().and_then(ProbePendingWork::from_json_str);
    let hint = hint.ok_or("the probe was told nothing")?;
    assert_eq!(hint.flags.get(feature::MONITORS), Some(&true));
    Ok(())
}

/// A monitor keeps its schedule as it was written, and is next checked when that schedule says.
#[tokio::test]
async fn a_monitor_is_next_checked_on_the_day_its_schedule_names() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitor = world.add_monitor("Website").await?;
    let probe = world.add_probe("connected", false).await?;
    let row = world.on(monitor, probe);
    let row = world.create(ROW, row, &world.as_owner()).await?;
    let check = (ROW, "nextPingAt", row);
    for (schedule, hour) in [("@monthly", 0), ("0 0 9 L * ?", 9), ("0 9 * * MON#2", 9)] {
        world.check_every(monitor, schedule).await?;
        let (interval, next) = world.next_check(monitor, check).await?;
        assert_eq!(interval, schedule);
        let time = (next.hour(), next.minute(), next.second());
        assert_eq!(time, (hour, 0, 0), "{schedule}: {next}");
        let is_its_day = match schedule {
            "@monthly" => next.day() == 1,
            "0 0 9 L * ?" => (next + TimeDelta::days(1)).day() == 1,
            _ => next.weekday() == Weekday::Mon && (8..=14).contains(&next.day()),
        };
        assert!(is_its_day, "{schedule}: {next}");
    }

    // One that says only how often is kept at the monitor's own minute (#14333).
    let before = Utc::now();
    world.check_every(monitor, "every hour").await?;
    let (interval, next) = world.next_check(monitor, check).await?;
    let own = [before, Utc::now()].map(|now| next_probe_check_after(monitor, "0 * * * *", now));
    assert!(own.contains(&Some(next)), "{interval}: {next}, not {own:?}");
    world.check_every(monitor, "0 9 * * MON#2").await?;

    let refused = world.check_every(monitor, "0 9 * * MON#6").await;
    assert!(refused.is_err(), "{refused:?}");
    let (interval, _) = world.next_check(monitor, check).await?;
    assert_eq!(interval, "0 9 * * MON#2");
    Ok(())
}

/// OneUptime Cloud looks after its global probes itself: a monitor on one never says that all its
/// probes went away. A self-hosted server's says it.
#[tokio::test]
async fn a_global_probe_that_went_away_is_said_on_a_self_hosted_server_only() -> TestResult {
    for (is_cloud, says) in [(false, ALL_GONE), (true, CHECKED)] {
        let world = World::with(|deps| deps.with_billing_enabled(is_cloud)).await?;
        let world = ou_testkit::or_skip!(world);
        let owner = world.as_owner();
        let monitor = world.add_monitor("API").await?;
        let global = world.add_probe("disconnected", true).await?;
        let row = world.create(ROW, world.on(monitor, global), &owner).await?;
        assert_eq!(world.says(monitor).await?, says, "cloud: {is_cloud}");
        // That no probe is on is said on both.
        world.delete(ROW, &[row], &owner).await?;
        assert_eq!(world.says(monitor).await?, NO_PROBE, "cloud: {is_cloud}");
    }
    Ok(())
}

/// OneUptime moves rows to another probe: each monitor has a probe once, also where one update
/// moves two of its rows.
#[tokio::test]
async fn rows_moved_to_another_probe_keep_one_row_a_probe() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let root = ou_db_pg::InteractionProps::root();
    let monitor = world.add_monitor("Port").await?;
    let first = world.add_probe("connected", false).await?;
    let second = world.add_probe("connected", false).await?;
    let gone = world.add_probe("disconnected", false).await?;
    let rows = [
        world.create(ROW, world.on(monitor, first), &root).await?,
        world.create(ROW, world.on(monitor, second), &root).await?,
    ];
    let checked = json!({"lastMonitoringLog": {"step": {"isOnline": true}}});
    world.update(ROW, &rows, checked, &root).await?;

    let to_gone = json!({"probeId": gone});
    let moved = world.update(ROW, &rows, to_gone.clone(), &root).await;
    assert_eq!(refusal(moved), "Probe is already added to this monitor.");
    let probes = world.stored(ROW, "probeId", &rows).await?;
    assert_eq!(probes, [json!(first), json!(second)]);
    let to_second = world.update(ROW, &rows[..1], json!({"probeId": second}), &root);
    let to_second = to_second.await;
    assert_eq!(
        refusal(to_second),
        "Probe is already added to this monitor."
    );

    // The last check was the other probe's; the monitor says what is so with the new one.
    world.update(ROW, &rows[..1], to_gone, &root).await?;
    let logs = world.stored(ROW, "lastMonitoringLog", &rows).await?;
    assert_eq!(logs, [json!({}), json!({"step": {"isOnline": true}})]);
    assert_eq!(world.says(monitor).await?, CHECKED);
    world.delete(ROW, &rows[1..], &root).await?;
    assert_eq!(world.says(monitor).await?, ALL_GONE);
    Ok(())
}

/// A probe that stops answering is said by each monitor only it checks, and unsaid when it is
/// back.
#[tokio::test]
async fn a_probe_that_goes_away_is_said_by_the_monitors_only_it_checks() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let root = ou_db_pg::InteractionProps::root();
    let probe = world.add_probe("connected", false).await?;
    let another = world.add_probe("connected", false).await?;
    let (alone, shared) = (
        world.add_monitor("DNS").await?,
        world.add_monitor("DNS").await?,
    );
    for (monitor, probe) in [(alone, probe), (shared, probe), (shared, another)] {
        world.create(ROW, world.on(monitor, probe), &root).await?;
    }
    for (connection, says) in [("disconnected", ALL_GONE), ("connected", CHECKED)] {
        let written = json!({"connectionStatus": connection});
        world.update("Probe", &[probe], written, &root).await?;
        assert_eq!(world.says(alone).await?, says, "{connection}");
        assert_eq!(world.says(shared).await?, CHECKED, "{connection}");
    }
    Ok(())
}

/// A global probe that was gone is written as connected when it registers again. The owners of the
/// monitors that only it checks hear once that they are checked again; those of OneUptime Cloud,
/// which looks after its global probes itself, hear nothing, as when it went away.
#[tokio::test]
async fn owners_hear_that_their_monitors_are_checked_when_a_global_probe_registers_again(
) -> TestResult {
    for is_cloud in [false, true] {
        let world = World::with(|deps| deps.with_billing_enabled(is_cloud)).await?;
        let world = ou_testkit::or_skip!(world);
        let root = ou_db_pg::InteractionProps::root();
        let global = world.add_probe("disconnected", true).await?;
        let another = world.add_probe("connected", false).await?;
        let (alone, shared) = (
            world.add_monitor("Website").await?,
            world.add_monitor("Website").await?,
        );
        for (monitor, probe) in [(alone, global), (shared, global), (shared, another)] {
            world.create(ROW, world.on(monitor, probe), &root).await?;
        }
        assert_eq!(world.told_of_monitors_of(global).await?.len(), 0);

        let registered = json!({"name": "Frankfurt", "connectionStatus": "connected"});
        for _ in 0..2 {
            let registered = registered.clone();
            world.update("Probe", &[global], registered, &root).await?;
            assert_eq!(world.says(alone).await?, CHECKED, "cloud: {is_cloud}");
        }
        let told = if is_cloud {
            Vec::new()
        } else {
            vec![json!([alone])]
        };
        assert_eq!(
            world.told_of_monitors_of(global).await?,
            told,
            "cloud: {is_cloud}"
        );
    }
    Ok(())
}

/// The one step of a monitor of an API, its token by the name of the secret.
const STEP: &str = "0b7f5a66-52a8-4a87-9d3b-0a7c5f0e7a01";

impl World {
    /// The `columns` of a probe's row as `props` reads them.
    async fn last_check(
        &self,
        row: Uuid,
        columns: &[&str],
        props: &InteractionProps,
    ) -> TestResult<Map<String, Value>> {
        let select = columns.iter().map(|name| (name.to_string(), json!(true)));
        self.selected(row, select.collect(), props).await
    }

    /// What `select` asks for of a probe's row, as `props` reads it.
    async fn selected(
        &self,
        row: Uuid,
        select: Map<String, Value>,
        props: &InteractionProps,
    ) -> TestResult<Map<String, Value>> {
        let query = Map::from_iter([("_id".to_string(), json!(row))]);
        let table = find_table(ROW).ok_or("no MonitorProbe table")?;
        let found = self
            .svc
            .find_by(table, query, Some(&select), None, 0, 10, props, false)
            .await?;
        Ok(found.rows.into_iter().next().ok_or("nothing is read")?)
    }

    /// How many rows a list of `query` in this order answers `props`.
    async fn listed(
        &self,
        query: &Map<String, Value>,
        sort: Option<&Map<String, Value>>,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let table = find_table(ROW).ok_or(DbError::BadData(ROW.to_string()))?;
        let select = object(json!({"_id": true}));
        let found = self
            .svc
            .find_by(
                table,
                query.clone(),
                Some(&select),
                sort,
                0,
                10,
                props,
                false,
            )
            .await?;
        Ok(found.rows.len() as u64)
    }

    /// How many rows a count of `query` finds for `props`.
    async fn counted(
        &self,
        query: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let table = find_table(ROW).ok_or(DbError::BadData(ROW.to_string()))?;
        let counted = self.svc.count_by(table, query.clone(), None, props, false);
        Ok(counted.await?.count)
    }
}

/// Queries by a text in what a probe's last check set as a cookie: of its step, in the whole
/// check, and in a group of filters.
fn searches_of_last_checks() -> [Map<String, Value>; 3] {
    let cookie = json!({"_type": "Search", "value": "sid=abcdef01"});
    let by_step = json!({"lastMonitoringLog": {STEP: cookie}});
    let anywhere = json!({
        "_type": "MultiSearch", "value": "sid=abcdef01", "fields": ["lastMonitoringLog"],
    });
    let in_a_group = json!({"_type": "FilterGroups", "groups": [by_step]});
    [
        by_step,
        json!({"_any": anywhere}),
        json!({"filterGroups": in_a_group}),
    ]
    .map(object)
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// A probe's last check is stored as the probe sent it, by this server and by the one before it:
/// probe agreement judges it again. Everybody else reads what the monitor's logs keep of it.
#[tokio::test]
async fn a_probes_last_check_hides_credentials_and_customers_data_from_every_reader() -> TestResult
{
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitor = world.add_monitor("API").await?;
    let url = "https://{{monitorSecrets.Host}}/v1/me?env=live&token={{monitorSecrets.Token}}";
    let steps = json!({"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": [{
        "_type": "MonitorStep",
        "value": {"id": STEP, "monitorDestination": {"_type": "URL", "value": url}},
    }]}});
    let root = InteractionProps::root_no_hooks();
    let steps = json!({"monitorSteps": steps});
    world.update("Monitor", &[monitor], steps, &root).await?;
    let probe = world.add_probe("connected", false).await?;
    let sent = json!({
        "monitorStepId": {"_type": "ObjectID", "value": STEP},
        "monitorDestination": {
            "_type": "URL", "value": "https://api.example.com/v1/me?env=live&token=abc&key=secret123",
        },
        "isOnline": true, "responseCode": 200,
        "responseHeaders": {
            "content-type": "application/json", "set-cookie": "sid=abcdef0123456789; Path=/",
            "authorization": "Bearer abc.def.ghi",
        },
        "responseBody": {
            "access_token": "tok_live_1234567890",
            "user": {"email": "jane.customer@example.com", "phone": "+1 555 0100", "plan": "free"},
        },
    });
    let mut stored = world.on(monitor, probe);
    stored["lastMonitoringLog"] = json!({STEP: sent, "taken-off": sent});
    let row = world.insert(ROW, stored.clone()).await?;

    let mut seen = sent.clone();
    seen["monitorDestination"] =
        json!("https://{{monitorSecrets.Host}}/v1/me?env=live&token=[REDACTED]");
    seen["responseHeaders"]["set-cookie"] = json!("[REDACTED]");
    seen["responseHeaders"]["authorization"] = json!("[REDACTED]");
    seen["responseBody"]["access_token"] = json!("[REDACTED]");
    seen["responseBody"]["user"]["email"] = json!("[REDACTED]");
    seen["responseBody"]["user"]["phone"] = json!("[REDACTED]");
    let mut of_no_step = seen.clone();
    of_no_step["monitorDestination"] =
        json!("https://api.example.com/v1/me?env=live&token=[REDACTED]&key=[REDACTED]");
    let seen = json!({STEP: seen, "taken-off": of_no_step});

    let viewer = world.as_person(world.add_member("grace").await?, "Viewer");
    let mut viewing_key = world.as_api_key();
    viewing_key.user_tenant_access_permission = viewer.user_tenant_access_permission.clone();
    let readers = [
        viewer.clone(),
        viewing_key,
        world.as_owner(),
        world.as_api_key(),
    ];
    let by_check = object(json!({"lastMonitoringLog": "ASC"}));
    for reader in &readers {
        let read = world
            .last_check(row, &["lastMonitoringLog"], reader)
            .await?;
        assert_eq!(read["lastMonitoringLog"], seen);
        // The monitor is read to know what to hide, and told only to those who ask for it.
        assert_eq!(read.get("monitorId"), None);
        // To say that it is left out is not to ask for it.
        for left_out in [json!(false), Value::Null] {
            let select = Map::from_iter([
                ("lastMonitoringLog".to_string(), json!(true)),
                ("monitorId".to_string(), left_out),
            ]);
            let read = world.selected(row, select, reader).await?;
            assert_eq!(read["lastMonitoringLog"], seen);
            assert_eq!(read.get("monitorId"), None);
        }
        let asked = ["monitorId", "lastMonitoringLog"];
        let read = world.last_check(row, &asked, reader).await?;
        assert_eq!(read["lastMonitoringLog"], seen);
        assert_eq!(read["monitorId"], json!(monitor));
        // Nor do the rows a search finds tell what is hidden, their number, or a list's order.
        let mut compared = vec![world.listed(&Map::new(), Some(&by_check), reader).await];
        for query in searches_of_last_checks() {
            compared.push(world.listed(&query, None, reader).await);
            compared.push(world.counted(&query, reader).await);
        }
        for refused in compared {
            let words = refused.err().ok_or("it was compared")?.to_string();
            assert!(
                words.contains("protected column 'lastMonitoringLog'"),
                "{words}"
            );
        }
        let is_checked = object(json!({"lastMonitoringLog": {"_type": "NotNull"}}));
        assert_eq!(world.listed(&is_checked, None, reader).await?, 1);
        assert_eq!(world.counted(&is_checked, reader).await?, 1);
    }

    // OneUptime itself reads the check as it came, and searches it.
    let root = InteractionProps::root();
    let read = world.last_check(row, &["lastMonitoringLog"], &root).await?;
    assert_eq!(read["lastMonitoringLog"], stored["lastMonitoringLog"]);
    assert_eq!(world.listed(&Map::new(), Some(&by_check), &root).await?, 1);
    for query in searches_of_last_checks() {
        assert_eq!(world.listed(&query, None, &root).await?, 1);
        assert_eq!(world.counted(&query, &root).await?, 1);
    }

    // A monitor that keeps no response content shows none, whoever asks.
    let off = json!({"keepResponseContent": false});
    let as_root = InteractionProps::root_no_hooks();
    world.update("Monitor", &[monitor], off, &as_root).await?;
    for reader in &readers {
        let read = world
            .last_check(row, &["lastMonitoringLog"], reader)
            .await?;
        for step in [STEP, "taken-off"] {
            let check = &read["lastMonitoringLog"][step];
            assert_eq!(check["responseCode"], 200, "{check}");
            assert_eq!(check["isResponseContentOmitted"], true, "{check}");
            assert_eq!(check.get("responseBody"), None, "{check}");
            assert_eq!(check.get("responseHeaders"), None, "{check}");
        }
    }

    // Of a monitor that is no longer there nobody knows whether it keeps the content.
    sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(monitor)
        .execute(&world.pool)
        .await?;
    let read = world
        .last_check(row, &["lastMonitoringLog"], &viewer)
        .await?;
    let check = &read["lastMonitoringLog"][STEP];
    assert_eq!(check["isResponseContentOmitted"], true, "{check}");
    assert_eq!(check.get("responseBody"), None, "{check}");
    assert_eq!(check.get("responseHeaders"), None, "{check}");
    Ok(())
}

/// "Test Monitor" is run within seconds: its probe is told at once that a test waits, instead of
/// finding it at its next poll up to a minute later.
#[tokio::test]
async fn a_probe_is_told_of_a_monitor_test_as_soon_as_it_is_made() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (probe, another) = (
        world.add_probe("connected", false).await?,
        world.add_probe("connected", false).await?,
    );
    let test = |steps: usize| {
        let step = json!({
            "_type": "MonitorStep",
            "value": {
                "monitorCriteria": {
                    "_type": "MonitorCriteria",
                    "value": { "monitorCriteriaInstanceArray": [] }
                }
            }
        });
        let steps = vec![step; steps];
        let steps = json!({"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": steps}});
        json!({"projectId": world.project, "probeId": probe, "monitorType": "API", "monitorSteps": steps})
    };
    let is_told = async |probe: Uuid| -> TestResult<bool> {
        let hint = world.cache.get(&key_for(&probe.to_string())).await?;
        let hint = hint.as_deref().and_then(ProbePendingWork::from_json_str);
        Ok(hint.is_some_and(|hint| hint.flags.get(feature::MONITOR_TESTS) == Some(&true)))
    };

    // One that is refused is no work.
    let refused = world
        .create("MonitorTest", test(101), &world.as_owner())
        .await;
    assert!(refusal(refused).contains("steps"));
    assert!(!is_told(probe).await?);
    world
        .create("MonitorTest", test(1), &world.as_owner())
        .await?;
    assert!(is_told(probe).await?);
    assert!(!is_told(another).await?);
    Ok(())
}

/// Issue #21673: `MonitorTest` create and update run `monitorSteps` through the same step reader as
/// `Monitor`, completing scheme-less URLs (`example.com/health` -> `https://example.com/health`),
/// normalizing request bodies and rolling times, and refusing invalid addresses.
#[tokio::test]
async fn a_monitor_test_reads_and_completes_its_steps_like_a_monitor() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let probe = world.add_probe("connected", false).await?;
    let make_steps = |step: Value| {
        let mut obj = step.as_object().cloned().unwrap_or_default();
        obj.insert(
            "monitorCriteria".to_string(),
            json!({
                "_type": "MonitorCriteria",
                "value": { "monitorCriteriaInstanceArray": [] }
            }),
        );
        json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": Value::Object(obj) }]
            }
        })
    };

    // 1. Scheme-less URL on create is completed with https://, and requestBody/rollingTime read alike.
    let created_id = world
        .create(
            "MonitorTest",
            json!({
                "projectId": world.project,
                "probeId": probe,
                "monitorType": "Website",
                "monitorSteps": make_steps(json!({
                    "monitorDestination": { "_type": "URL", "value": "example.com/health" },
                    "requestBody": { "ok": true },
                    "metricMonitor": { "rollingTime": "15 minutes" }
                })),
                "isInQueue": true
            }),
            &world.as_owner(),
        )
        .await?;
    let stored_steps = async |id: Uuid| -> TestResult<Value> {
        Ok(
            sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "MonitorTest" WHERE "_id" = $1"#)
                .bind(id)
                .fetch_one(&world.pool)
                .await?,
        )
    };
    let step_ptr = "/value/monitorStepsInstanceArray/0/value";
    let created = stored_steps(created_id).await?;
    assert_eq!(
        created.pointer(&format!("{step_ptr}/monitorDestination/value")),
        Some(&json!("https://example.com/health"))
    );
    assert!(created
        .pointer(&format!("{step_ptr}/requestBody"))
        .and_then(Value::as_str)
        .is_some());
    assert_eq!(
        created.pointer(&format!("{step_ptr}/metricMonitor/rollingTime")),
        Some(&json!("Past 15 Minutes"))
    );

    // 2. Host:port without scheme is completed to https://localhost:8080/.
    let local_id = world
        .create(
            "MonitorTest",
            json!({
                "projectId": world.project,
                "probeId": probe,
                "monitorType": "Website",
                "monitorSteps": make_steps(json!({
                    "monitorDestination": { "_type": "URL", "value": "localhost:8080" }
                })),
                "isInQueue": true
            }),
            &world.as_owner(),
        )
        .await?;
    let local_test = stored_steps(local_id).await?;
    assert_eq!(
        local_test.pointer(&format!("{step_ptr}/monitorDestination/value")),
        Some(&json!("https://localhost:8080/"))
    );

    // 3. Invalid hostname is refused on create.
    let bad = world
        .create(
            "MonitorTest",
            json!({
                "projectId": world.project,
                "probeId": probe,
                "monitorType": "Ping",
                "monitorSteps": make_steps(json!({
                    "monitorDestination": { "_type": "Hostname", "value": "not a hostname" }
                })),
                "isInQueue": true
            }),
            &world.as_owner(),
        )
        .await;
    assert!(refusal(bad).contains("not in valid format"));

    // 4. Updating `monitorSteps` on an existing `MonitorTest` also completes scheme-less URLs.
    world
        .update(
            "MonitorTest",
            &[created_id],
            json!({
                "monitorSteps": make_steps(json!({
                    "monitorDestination": { "_type": "URL", "value": "api.example.com/ping" }
                }))
            }),
            &world.as_owner(),
        )
        .await?;
    let updated = stored_steps(created_id).await?;
    assert_eq!(
        updated.pointer(&format!("{step_ptr}/monitorDestination/value")),
        Some(&json!("https://api.example.com/ping"))
    );
    Ok(())
}
