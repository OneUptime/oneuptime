//! A monitor says whether a probe checks it - "No probes are enabled on this monitor", or every
//! probe on it went away - and says it again whenever a probe is added to it, switched on or off
//! on it, or taken off it (Node's `MonitorProbeService` and `MonitorService`).

use serde_json::{json, Value};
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
    let events = world.audit.events();
    let times_told = monitors.iter().map(|monitor| {
        let told = events.iter().filter(|event| {
            event.table_name == "Monitor"
                && event.operation == "update"
                && event.record_id == monitor.to_string()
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
