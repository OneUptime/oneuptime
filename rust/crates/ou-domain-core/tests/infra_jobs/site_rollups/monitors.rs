//! Issue #22009: a site's status counts the monitors at it beside its network devices, so a store
//! whose server is down is not shown as up because its router answers. A monitor that stands for a
//! device already counted is not counted beside it.

use super::{deps, device_answers, estate, site_status, timeline, Estate};
use crate::support::{AnyError, TestResult};
use chrono::Utc;
use ou_domain_core::network_site_rollup::{
    recompute_rollup_for_site, SiteRollupOutcome, SiteRollupWriter,
};
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use uuid::Uuid;

/// HQ, whose alerts are on, above a store whose two switches answer.
struct World {
    deps: ExecutorDeps,
    estate: Estate,
    degraded: Uuid,
    pool: PgPool,
    _database: ou_testkit::TestPgDatabase,
}

impl World {
    /// `None` where there is no database to test on.
    async fn open() -> Result<Option<Self>, AnyError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let estate = estate(&pool, &database).await?;
        device_answers(&pool, estate.down, true).await?;
        let degraded = sqlx::query_scalar(
            r#"SELECT "_id" FROM "MonitorStatus" WHERE "projectId" = $1 AND "name" = 'Degraded'"#,
        )
        .bind(estate.project)
        .fetch_one(&pool)
        .await?;
        Ok(Some(Self {
            deps: deps(&pool)?,
            estate,
            degraded,
            pool,
            _database: database,
        }))
    }

    /// Adds a monitor of the type `kind`, whose status is `status`, at the store.
    async fn monitor(&self, kind: &str, status: Uuid) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r#"INSERT INTO "Monitor" ("projectId", "name", "slug", "monitorType", "siteId",
                 "currentMonitorStatusId", "version")
               VALUES ($1, $2, 'monitor-' || gen_random_uuid(), $2, $3, $4, 1) RETURNING "_id""#,
        )
        .bind(self.estate.project)
        .bind(kind)
        .bind(self.estate.child)
        .bind(status)
        .fetch_one(&self.pool)
        .await
    }

    /// Sets the columns `values` of a row, or of every row where none is named.
    async fn set(&self, table: &str, row: Option<Uuid>, values: &str) -> Result<(), sqlx::Error> {
        let which = row.map_or("TRUE".to_string(), |id| format!(r#""_id" = '{id}'"#));
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET {values} WHERE {which}"#
        )))
        .execute(&self.pool)
        .await
        .map(|_| ())
    }

    async fn has_status(&self, monitor: Uuid, status: Uuid) -> Result<(), sqlx::Error> {
        let values = format!(r#""currentMonitorStatusId" = '{status}'"#);
        self.set("Monitor", Some(monitor), &values).await
    }

    async fn roll_up(&self, site: Uuid) -> Result<SiteRollupOutcome, AnyError> {
        let writer = SiteRollupWriter {
            service: self.deps.service.as_ref(),
            pool: &self.pool,
            alerts_disabled: false,
        };
        Ok(recompute_rollup_for_site(&writer, site, Utc::now()).await?)
    }

    /// The statuses the store and HQ above it roll up to.
    async fn statuses(&self) -> Result<[Option<Uuid>; 2], AnyError> {
        let mut statuses = [None; 2];
        for (status, site) in statuses
            .iter_mut()
            .zip([self.estate.child, self.estate.root])
        {
            self.roll_up(site).await?;
            *status = site_status(&self.pool, site).await?.0;
        }
        Ok(statuses)
    }
}

#[tokio::test]
async fn a_server_that_is_down_makes_its_site_and_those_above_unhealthy() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let (operational, offline) = (world.estate.operational, world.estate.offline);
    let server = world.monitor("Website", operational).await?;
    assert_eq!(world.statuses().await?, [Some(operational); 2]);

    // The switches still answer.
    for status in [offline, world.degraded] {
        world.has_status(server, status).await?;
        assert_eq!(world.statuses().await?, [Some(status); 2]);
    }
    let (_, alert) = site_status(&world.pool, world.estate.root).await?;
    let (title, description): (String, String) =
        sqlx::query_as(r#"SELECT "title", "description" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert.ok_or("HQ's alert is open")?)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(title, "Network site HQ is Offline");
    assert!(
        description.contains("rolled up from the devices and monitors at this site"),
        "{description}"
    );

    world.has_status(server, operational).await?;
    assert_eq!(world.statuses().await?, [Some(operational); 2]);
    assert_eq!(
        site_status(&world.pool, world.estate.root).await?.1,
        None,
        "the alert of a site that is up again is resolved"
    );
    assert_eq!(
        timeline(&world.pool, world.estate.root).await?,
        [
            (operational, true),
            (offline, true),
            (world.degraded, true),
            (operational, false)
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_share_counts_devices_and_monitors_alike() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    world
        .set(
            "NetworkSite",
            None,
            r#""healthRollupPolicy" = 'PercentThreshold', "offlineThresholdPercent" = 50"#,
        )
        .await?;
    // One of three is down, then two of four: half of what the site has.
    for expected in [world.degraded, world.estate.offline] {
        world.monitor("Website", world.estate.offline).await?;
        assert_eq!(world.statuses().await?, [Some(expected); 2]);
    }
    Ok(())
}

#[tokio::test]
async fn a_site_with_monitors_only_has_their_health_until_the_last_one_leaves() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    world
        .set("NetworkDevice", None, r#""siteId" = NULL"#)
        .await?;
    assert_eq!(world.statuses().await?, [None; 2], "nothing is there yet");
    let server = world.monitor("Server", world.estate.offline).await?;
    assert_eq!(world.statuses().await?, [Some(world.estate.offline); 2]);
    let (_, alert) = site_status(&world.pool, world.estate.root).await?;
    let alert = alert.ok_or("HQ's alert is open")?;

    world
        .set("Monitor", Some(server), r#""siteId" = NULL"#)
        .await?;
    assert_eq!(
        world.roll_up(world.estate.root).await?,
        SiteRollupOutcome::Cleared
    );
    assert_eq!(
        site_status(&world.pool, world.estate.root).await?,
        (None, None)
    );
    let why: String = sqlx::query_scalar(
        r#"SELECT "rootCause" FROM "AlertStateTimeline"
           WHERE "alertId" = $1 AND "alertStateId" = $2"#,
    )
    .bind(alert)
    .bind(world.estate.resolved_state)
    .fetch_one(&world.pool)
    .await?;
    assert!(
        why.contains("or no device or monitor is left at the site"),
        "{why}"
    );
    Ok(())
}

/// A status nobody checks any more is only what a last check saw (#6965).
#[tokio::test]
async fn only_a_monitor_that_is_checked_votes() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let server = world.monitor("Website", world.estate.offline).await?;
    let (up, down) = (Some(world.estate.operational), Some(world.estate.offline));
    for (values, undone, expected) in [
        (
            r#""disableActiveMonitoring" = TRUE"#,
            r#""disableActiveMonitoring" = FALSE"#,
            up,
        ),
        (r#""isArchived" = TRUE"#, r#""isArchived" = FALSE"#, up),
        (r#""deletedAt" = now()"#, r#""deletedAt" = NULL"#, up),
        // An incident somebody declared holds the checks, and says how the server is.
        (
            r#""disableActiveMonitoringBecauseOfManualIncident" = TRUE"#,
            r#""disableActiveMonitoringBecauseOfManualIncident" = FALSE"#,
            down,
        ),
    ] {
        world.set("Monitor", Some(server), values).await?;
        assert_eq!(world.statuses().await?, [expected; 2], "{values}");
        world.set("Monitor", Some(server), undone).await?;
        assert_eq!(world.statuses().await?, [down; 2], "{undone}");
    }
    Ok(())
}

/// Planned work on a monitor holds it back, as the devices of a site under maintenance are held
/// back from the sites above: it is no outage, and still part of a share.
#[tokio::test]
async fn planned_work_on_a_monitor_is_no_outage_of_its_site() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let up = Some(world.estate.operational);
    let held = r#""disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = TRUE"#;
    let server = world.monitor("Server", world.estate.offline).await?;
    world.set("Monitor", Some(server), held).await?;
    assert_eq!(world.statuses().await?, [up; 2]);

    // Of the store's four, one is down and one held back: a quarter is under the threshold of a
    // third, and a third would not be.
    world.monitor("Website", world.estate.offline).await?;
    world
        .set(
            "NetworkSite",
            None,
            r#""healthRollupPolicy" = 'PercentThreshold', "offlineThresholdPercent" = 33"#,
        )
        .await?;
    assert_eq!(world.statuses().await?, [Some(world.degraded); 2]);

    // Nothing but planned work: up, as a site above a maintained one is.
    world
        .set("NetworkDevice", None, r#""siteId" = NULL"#)
        .await?;
    world.set("Monitor", None, held).await?;
    assert_eq!(world.statuses().await?, [up; 2]);
    Ok(())
}

#[tokio::test]
async fn a_site_under_maintenance_holds_its_monitors_back_from_the_sites_above() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    world.monitor("Server", world.estate.offline).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"WITH "ongoing" AS (
             INSERT INTO "ScheduledMaintenanceState" ("projectId", "name", "slug", "color", "order",
               "isOngoingState", "version")
             VALUES ('{project}', 'Ongoing', 'ongoing-' || gen_random_uuid(), '#000000', 2, TRUE, 1)
             RETURNING "_id"
           ), "event" AS (
             INSERT INTO "ScheduledMaintenance" ("projectId", "title", "slug",
               "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "version")
             SELECT '{project}', 'Store refit', 'refit-' || gen_random_uuid(), "_id", now(),
                    now() + interval '1 hour', 1 FROM "ongoing"
             RETURNING "_id"
           )
           INSERT INTO "ScheduledMaintenanceNetworkSite" ("scheduledMaintenanceId", "networkSiteId")
           SELECT "_id", '{store}' FROM "event""#,
        project = world.estate.project,
        store = world.estate.child,
    )))
    .execute(&world.pool)
    .await?;
    assert_eq!(
        world.statuses().await?,
        [Some(world.estate.offline), Some(world.estate.operational)],
        "the store shows its planned outage, HQ none"
    );
    Ok(())
}

/// How a monitor comes to stand for a network device.
#[derive(Debug, Clone, Copy)]
enum StandsFor {
    /// The device has its status from it, or a policy made it: `NetworkDevice.monitorId`.
    ItsStatus,
    /// A Ping or IP monitor added for it: `Monitor.networkDeviceId`.
    ItsAddress,
    /// One a discovery policy made for it: `Monitor.autoProvisionedNetworkDeviceId`.
    ItsPolicy,
    /// A Network Device monitor that names it in its steps: `MonitorNetworkDevice`.
    ItsSteps,
}

/// One outage is one vote: the device's, whose own monitor is at the site too. Told by a share,
/// which would count the store's outage twice.
#[tokio::test]
async fn a_monitor_that_stands_for_a_device_is_not_counted_beside_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let (degraded, offline) = (Some(world.degraded), Some(world.estate.offline));
    let device = world.estate.down;
    device_answers(&world.pool, device, false).await?;
    world
        .set(
            "NetworkSite",
            None,
            r#""healthRollupPolicy" = 'PercentThreshold', "offlineThresholdPercent" = 60"#,
        )
        .await?;
    // Counted twice, two of three would be down.
    for (kind, stands_for, expected) in [
        ("Network Device", StandsFor::ItsStatus, degraded),
        ("Port", StandsFor::ItsStatus, degraded),
        ("Ping", StandsFor::ItsAddress, degraded),
        ("IP", StandsFor::ItsPolicy, degraded),
        ("Network Device", StandsFor::ItsSteps, degraded),
        // The device can answer while its port does not: two things to know.
        ("Port", StandsFor::ItsAddress, offline),
        ("Website", StandsFor::ItsPolicy, offline),
    ] {
        let monitor = world.monitor(kind, world.estate.offline).await?;
        let of_device = format!("'{device}'");
        match stands_for {
            StandsFor::ItsStatus => {
                let values = format!(r#""monitorId" = '{monitor}'"#);
                world.set("NetworkDevice", Some(device), &values).await?;
            }
            StandsFor::ItsAddress => {
                let values = format!(r#""networkDeviceId" = {of_device}"#);
                world.set("Monitor", Some(monitor), &values).await?;
            }
            StandsFor::ItsPolicy => {
                let values = format!(r#""autoProvisionedNetworkDeviceId" = {of_device}"#);
                world.set("Monitor", Some(monitor), &values).await?;
            }
            StandsFor::ItsSteps => {
                sqlx::query(
                    r#"INSERT INTO "MonitorNetworkDevice" ("projectId", "monitorId",
                         "networkDeviceId", "version") VALUES ($1, $2, $3, 1)"#,
                )
                .bind(world.estate.project)
                .bind(monitor)
                .bind(device)
                .execute(&world.pool)
                .await?;
            }
        }
        assert_eq!(
            world.statuses().await?,
            [expected; 2],
            "{kind} {stands_for:?}"
        );
        world
            .set("NetworkDevice", Some(device), r#""monitorId" = NULL"#)
            .await?;
        sqlx::query(r#"DELETE FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor)
            .execute(&world.pool)
            .await?;
    }
    Ok(())
}

/// Where its device is counted the monitor is not: at its own site it is the only one that speaks.
#[tokio::test]
async fn a_monitor_whose_device_is_at_another_site_counts_at_its_own() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let (operational, offline) = (Some(world.estate.operational), Some(world.estate.offline));
    let device = world.estate.down;
    let monitor = world.monitor("Ping", world.estate.offline).await?;
    let values = format!(r#""networkDeviceId" = '{device}'"#);
    world.set("Monitor", Some(monitor), &values).await?;
    // Beside its device, which answers its own probe, it has no say.
    assert_eq!(world.statuses().await?, [operational; 2]);

    // The device is moved up to HQ: the store has the monitor alone, and HQ has both.
    let values = format!(r#""siteId" = '{}'"#, world.estate.root);
    world.set("NetworkDevice", Some(device), &values).await?;
    assert_eq!(world.statuses().await?, [offline, operational]);

    // A device that is archived is counted nowhere, so its monitor speaks everywhere.
    world
        .set("NetworkDevice", Some(device), r#""isArchived" = TRUE"#)
        .await?;
    assert_eq!(world.statuses().await?, [offline; 2]);
    Ok(())
}
