//! What the monitors at a site say of its health.
//!
//! A monitor may be at a site itself (`Monitor.siteId`): it watches something there that is no
//! network device, a server or a website, say. It votes with its status in the rollup of its site
//! and of every site above, as a device that reports through a monitor does.
//!
//! - A monitor that only says whether a network device answers stands for that device. Where the
//!   device is counted the monitor is not: one outage is one vote.
//! - A monitor whose monitoring is turned off has no vote, and an archived one is counted nowhere:
//!   its status is only what its last check saw (#6965).
//! - A monitor that a maintenance event in progress holds is held back, as the devices of a site
//!   under maintenance are from the sites above it: nothing checks it while the work goes on.

use super::{db, DeviceHealthGroup};
use ou_db_pg::DbError;
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// What is read of a monitor for its vote, as SQL over the monitors as `m`, each with its name in
/// the answer: monitors alike in all of it are one group.
pub(crate) fn vote_columns(m: &str) -> [(String, &'static str); 3] {
    [
        (
            format!(
                r#"CASE WHEN {m}."disableActiveMonitoring" IS NOT TRUE THEN {m}."currentMonitorStatusId" END"#
            ),
            "monitorStatusId",
        ),
        (
            format!(r#"({m}."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" IS TRUE)"#),
            "isInMaintenance",
        ),
        (sites_of_devices_stood_for(m), "deviceSiteIds"),
    ]
}

/// The sites of the network devices that the monitor `m` stands for, as SQL: where the rollup of a
/// site counts one of those devices, it does not count the monitor. It stands for the device that
/// has its status from it, or that an alert policy made it for (`NetworkDevice.monitorId`), for
/// those a Network Device monitor names in its steps (`MonitorNetworkDevice`), and, as a Ping or IP
/// monitor, for the one it was added or made for.
///
/// A monitor of another type on a device's address, of a port or a website, say, stands for itself:
/// it can be down while the device answers.
fn sites_of_devices_stood_for(m: &str) -> String {
    let is_counted =
        r#"d."siteId" IS NOT NULL AND d."isArchived" = false AND d."deletedAt" IS NULL"#;
    format!(
        r#"ARRAY(
             SELECT d."siteId" FROM "NetworkDevice" d
             WHERE d."monitorId" = {m}."_id" AND {is_counted}
           UNION
             SELECT d."siteId" FROM "NetworkDevice" d
             WHERE d."_id" IN ({m}."networkDeviceId", {m}."autoProvisionedNetworkDeviceId")
               AND {m}."monitorType" IN ('Ping', 'IP') AND {is_counted}
           UNION
             SELECT d."siteId" FROM "MonitorNetworkDevice" n
             JOIN "NetworkDevice" d ON d."_id" = n."networkDeviceId"
             WHERE n."monitorId" = {m}."_id" AND n."deletedAt" IS NULL AND {is_counted}
           ORDER BY 1)"#
    )
}

/// The monitors of a subtree as health buckets, each like that of devices which report through a
/// monitor.
#[derive(Debug, Default)]
pub(super) struct MonitorVotes {
    /// Those that vote.
    pub voting: Vec<DeviceHealthGroup>,
    /// Those that planned work holds back.
    pub held_back: Vec<DeviceHealthGroup>,
}

/// The monitors at the sites `subtree` of `project_id`, those that stand for a device at one of
/// them left out. Those at the sites `suppressed` are held back, and those under maintenance
/// themselves.
pub(super) async fn monitor_votes(
    pool: &PgPool,
    project_id: Uuid,
    subtree: &[Uuid],
    suppressed: &[Uuid],
) -> Result<MonitorVotes, DbError> {
    let mut votes = MonitorVotes::default();
    if subtree.is_empty() {
        return Ok(votes);
    }
    let columns = vote_columns("m")
        .map(|(sql, name)| format!(r#"{sql} AS "{name}""#))
        .join(", ");
    let sql = format!(
        r#"SELECT {columns}, m."siteId" = ANY($3) AS "isAtSuppressedSite",
                  COUNT(*)::bigint AS "monitorCount"
           FROM "Monitor" m
           WHERE m."projectId" = $1
             AND m."siteId" = ANY($2)
             AND m."isArchived" IS NOT TRUE
             AND m."deletedAt" IS NULL
           GROUP BY 1, 2, 3, 4"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(subtree)
        .bind(suppressed)
        .fetch_all(pool)
        .await
        .map_err(db)?;
    let subtree: HashSet<&Uuid> = subtree.iter().collect();
    for row in rows {
        let device_sites: Vec<Uuid> = row.try_get("deviceSiteIds").map_err(db)?;
        if device_sites.iter().any(|site| subtree.contains(site)) {
            continue;
        }
        let is_in_maintenance: bool = row.try_get("isInMaintenance").map_err(db)?;
        let is_at_suppressed_site: bool = row.try_get("isAtSuppressedSite").map_err(db)?;
        let votes = if is_in_maintenance || is_at_suppressed_site {
            &mut votes.held_back
        } else {
            &mut votes.voting
        };
        votes.push(DeviceHealthGroup {
            monitor_status_id: row.try_get("monitorStatusId").map_err(db)?,
            monitoring_method: Some("Monitor".to_string()),
            device_count: row.try_get("monitorCount").map_err(db)?,
            ..DeviceHealthGroup::default()
        });
    }
    Ok(votes)
}
