//! What a network device takes from the monitors that watch it, and the rollups that its site, and
//! the site such a monitor is at itself, are then due (Node's
//! `NetworkDeviceService.refreshStampedMonitorStatus`,
//! `NetworkSiteService.onMonitorStatusChanged` and `NetworkSiteRollupQueue`).
//!
//! A device carries a status (`currentMonitorStatusId`) that its pill, the map and the health of
//! its site read. Whose status that is depends on how it is monitored:
//!
//! - A monitor-backed device (`monitoringMethod` "Monitor") is polled by nobody. It has the
//!   status of the monitor it is bound to (`monitorId`), of any type, and is reachable unless
//!   that status is an offline one.
//! - A device its probe polls has the status of the Network Device monitors that name it in
//!   their steps (`MonitorNetworkDevice`), and of the monitor it is bound to. Whether it is
//!   reachable is for its polls to say, and only as long as they come: one that nobody polls, as
//!   its polling is turned off or it has no probe, is neither up nor down
//!   ([`forget_polls_nobody_renews`]). It reads Pending until its next poll.
//!
//! The status of a monitor that is not checked - its monitoring turned off, or archived - is no
//! verdict on anything (#6965): a monitor-backed device bound to one has no status and reads
//! Pending, and a polled device keeps the one it has.

use ou_jobs::{EnqueueJob, PgJobQueue};
use serde_json::json;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::time::Duration;
use uuid::Uuid;

/// The job that rolls up a project's due sites (`NETWORK_SITE_ROLLUP_JOB`).
pub const NETWORK_SITE_ROLLUP_JOB: &str = "NetworkSite:RecomputeDueRollups";

/// How long after the first request of a burst the project's job runs, so that it answers the
/// rest of the burst too (`NetworkSiteRollupQueue.DELAY_MS`).
const ROLLUP_JOB_DELAY: Duration = Duration::from_secs(5);

/// A site is marked by making it due now. The rows are locked in one order, so that two requests
/// that meet at the sites above theirs never wait for each other.
const MARK_SITES_DUE_SQL: &str = r#"
    WITH RECURSIVE "chain" AS (
        SELECT s."_id", s."parentSiteId", 0 AS "level" FROM "NetworkSite" s
        WHERE s."_id" = ANY($2) AND s."projectId" = $1 AND s."deletedAt" IS NULL
      UNION
        SELECT p."_id", p."parentSiteId", c."level" + 1 FROM "NetworkSite" p
        JOIN "chain" c ON p."_id" = c."parentSiteId"
        WHERE p."projectId" = $1 AND p."deletedAt" IS NULL AND c."level" < 64
    ),
    "notDueYet" AS (
        SELECT s."_id" FROM "NetworkSite" s
        WHERE s."_id" IN (SELECT "_id" FROM "chain") AND s."nextRollupDueAt" > now()
        ORDER BY s."_id"
        FOR NO KEY UPDATE
    )
    UPDATE "NetworkSite" s SET "nextRollupDueAt" = now()
    FROM "notDueYet" n WHERE s."_id" = n."_id""#;

/// Monitor-backed devices as their monitors have them now; each row says whether it changed.
const RESTAMP_SQL: &str = r#"
    WITH "wanted" AS (
        SELECT d."_id", d."projectId", d."siteId", m."currentMonitorStatusId" AS "status",
               CASE WHEN m."currentMonitorStatusId" IS NOT NULL
                    THEN s."isOfflineState" IS NOT TRUE END AS "isReachable"
        FROM "NetworkDevice" d
        LEFT JOIN "Monitor" m
          ON m."_id" = d."monitorId" AND m."projectId" = d."projectId" AND m."deletedAt" IS NULL
         AND m."isArchived" IS NOT TRUE AND m."disableActiveMonitoring" IS NOT TRUE
        LEFT JOIN "MonitorStatus" s
          ON s."_id" = m."currentMonitorStatusId" AND s."deletedAt" IS NULL
        WHERE (d."_id" = ANY($1) OR d."monitorId" = ANY($2)) AND d."deletedAt" IS NULL
          AND lower(btrim(COALESCE(d."monitoringMethod", ''))) = 'monitor'
    ),
    "written" AS (
        UPDATE "NetworkDevice" d
        SET "currentMonitorStatusId" = w."status", "isReachable" = w."isReachable",
            "updatedAt" = now(), "version" = d."version" + 1
        FROM "wanted" w
        WHERE d."_id" = w."_id"
          AND (d."currentMonitorStatusId" IS DISTINCT FROM w."status"
               OR d."isReachable" IS DISTINCT FROM w."isReachable")
        RETURNING d."_id"
    )
    SELECT w."projectId", w."siteId", w."_id" IN (SELECT "_id" FROM "written") FROM "wanted" w"#;

/// What the last poll of a device found, on those of the devices `$1`, or of all, that no probe
/// polls. When it was last polled and seen stays, as that is no verdict.
const FORGET_POLLS_NOBODY_RENEWS_SQL: &str = r#"
    UPDATE "NetworkDevice"
    SET "isReachable" = NULL, "isSnmpReachable" = NULL,
        "interfacesTotal" = NULL, "interfacesUp" = NULL, "interfacesDown" = NULL,
        "updatedAt" = now(), "version" = "version" + 1
    WHERE ($1::uuid[] IS NULL OR "_id" = ANY($1)) AND "deletedAt" IS NULL
      AND (NOT "isPollingEnabled" OR "probeId" IS NULL)
      AND lower(btrim(COALESCE("monitoringMethod", ''))) <> 'monitor'
      AND num_nonnulls("isReachable", "isSnmpReachable",
                       "interfacesTotal", "interfacesUp", "interfacesDown") > 0
    RETURNING "projectId", "siteId""#;

/// The status of the checked monitors among `$1`, on the devices they watch that a probe polls.
const STAMP_POLLED_DEVICES_SQL: &str = r#"
    WITH "checked" AS (
        SELECT "_id", "projectId", "currentMonitorStatusId" AS "status" FROM "Monitor"
        WHERE "_id" = ANY($1) AND "deletedAt" IS NULL AND "currentMonitorStatusId" IS NOT NULL
          AND "isArchived" IS NOT TRUE AND "disableActiveMonitoring" IS NOT TRUE
    ),
    "watched" AS (
        SELECT c."_id" AS "monitorId", d."_id" AS "deviceId"
        FROM "checked" c JOIN "NetworkDevice" d ON d."monitorId" = c."_id"
      UNION
        SELECT c."_id", n."networkDeviceId"
        FROM "checked" c JOIN "MonitorNetworkDevice" n
          ON n."monitorId" = c."_id" AND n."deletedAt" IS NULL
    ),
    "reached" AS (
        SELECT DISTINCT ON (d."_id") d."_id", d."projectId", d."siteId", c."status"
        FROM "watched" w
        JOIN "checked" c ON c."_id" = w."monitorId"
        JOIN "NetworkDevice" d
          ON d."_id" = w."deviceId" AND d."projectId" = c."projectId" AND d."deletedAt" IS NULL
        WHERE lower(btrim(COALESCE(d."monitoringMethod", ''))) <> 'monitor'
        ORDER BY d."_id", c."_id"
    ),
    "written" AS (
        UPDATE "NetworkDevice" d
        SET "currentMonitorStatusId" = r."status", "updatedAt" = now(), "version" = d."version" + 1
        FROM "reached" r
        WHERE d."_id" = r."_id" AND d."currentMonitorStatusId" IS DISTINCT FROM r."status"
    )
    SELECT "projectId", "siteId" FROM "reached""#;

/// The sites these monitors are at themselves (`Monitor.siteId`), each with its project.
const SITES_OF_MONITORS_SQL: &str = r#"
    SELECT DISTINCT "projectId", "siteId" FROM "Monitor"
    WHERE "_id" = ANY($1) AND "siteId" IS NOT NULL AND "deletedAt" IS NULL"#;

/// Has `site_ids` of `project_id`, and every site above them, rolled up by the project's rollup
/// job within seconds (`requestRollupsForSitesAndAncestors`): they are made due now, and the job
/// is queued. Never fails: a site left due is rolled up by the stale-rollup sweep.
pub async fn request_site_rollups(pool: &PgPool, project_id: Uuid, site_ids: &[Uuid]) {
    if site_ids.is_empty() {
        return;
    }
    let marked = sqlx::query(MARK_SITES_DUE_SQL)
        .bind(project_id)
        .bind(site_ids)
        .execute(pool)
        .await;
    if let Err(error) = marked {
        tracing::error!(
            project_id = %project_id,
            error = %error,
            "Could not mark network sites of project {project_id} due for their rollup"
        );
        return;
    }
    queue_site_rollup_job(pool, project_id).await;
}

/// Queues the project's rollup job. One waits at a time, and it waits for the one that runs: a
/// site marked while that one is at work is rolled up by the job after it.
pub async fn queue_site_rollup_job(pool: &PgPool, project_id: Uuid) {
    let mut job = EnqueueJob::new(
        "Worker",
        json!({
            "jobName": NETWORK_SITE_ROLLUP_JOB,
            "data": { "projectId": project_id.to_string() },
        }),
    );
    job.delay = ROLLUP_JOB_DELAY;
    job.waiting_dedup_key = Some(format!("network-site-rollup:{project_id}"));
    if let Err(error) = PgJobQueue::new(pool.clone()).enqueue(&job).await {
        tracing::warn!(
            project_id = %project_id,
            error = %error,
            "Could not queue the network site rollup job of project {project_id}; the stale-rollup sweep rolls its sites up"
        );
    }
}

/// [`request_site_rollups`] of the sites of these devices or monitors, each with its project; one
/// that is at no site asks for none.
pub async fn roll_up_sites(pool: &PgPool, sites: impl IntoIterator<Item = (Uuid, Option<Uuid>)>) {
    let mut by_project: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
    for (project_id, site_id) in sites {
        if let Some(site_id) = site_id {
            by_project.entry(project_id).or_default().push(site_id);
        }
    }
    for (project_id, mut site_ids) in by_project {
        site_ids.sort_unstable();
        site_ids.dedup();
        request_site_rollups(pool, project_id, &site_ids).await;
    }
}

/// Monitor-backed devices.
#[derive(Debug, Clone, Copy)]
pub enum MonitorBacked<'a> {
    /// Those of these devices that are.
    Devices(&'a [Uuid]),
    /// Those bound to one of these monitors.
    BoundTo(&'a [Uuid]),
}

/// A monitor-backed device: its project, its site, and whether its status or its reachability
/// was another before.
type Restamped = (Uuid, Option<Uuid>, bool);

async fn restamp(pool: &PgPool, which: MonitorBacked<'_>) -> Result<Vec<Restamped>, sqlx::Error> {
    let (devices, monitors): (&[Uuid], &[Uuid]) = match which {
        MonitorBacked::Devices(devices) => (devices, &[]),
        MonitorBacked::BoundTo(monitors) => (&[], monitors),
    };
    sqlx::query_as(RESTAMP_SQL)
        .bind(devices)
        .bind(monitors)
        .fetch_all(pool)
        .await
}

/// Gives monitor-backed devices the status and reachability their monitors give them now, or
/// none where no checked monitor does, and has the sites of those that changed rolled up
/// (`refreshStampedMonitorStatus`). Answers how many changed.
pub async fn restamp_monitor_backed_devices(
    pool: &PgPool,
    which: MonitorBacked<'_>,
) -> Result<usize, sqlx::Error> {
    let mut devices = restamp(pool, which).await?;
    devices.retain(|(_, _, is_changed)| *is_changed);
    let sites = devices.iter().map(|(project, site, _)| (*project, *site));
    roll_up_sites(pool, sites).await;
    Ok(devices.len())
}

/// Takes what their last poll found from those of `devices`, or of all devices, that no probe
/// polls: nothing would ever correct it. Their sites are rolled up without them. Answers how many
/// there were.
pub async fn forget_polls_nobody_renews(
    pool: &PgPool,
    devices: Option<&[Uuid]>,
) -> Result<usize, sqlx::Error> {
    let sites: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(FORGET_POLLS_NOBODY_RENEWS_SQL)
        .bind(devices)
        .fetch_all(pool)
        .await?;
    let count = sites.len();
    roll_up_sites(pool, sites).await;
    Ok(count)
}

/// The sites these monitors are at, to roll up. Never fails: a site that could not be read is
/// rolled up by its safety net.
async fn sites_of_monitors(pool: &PgPool, monitor_ids: &[Uuid]) -> Vec<(Uuid, Option<Uuid>)> {
    let sites = sqlx::query_as(SITES_OF_MONITORS_SQL)
        .bind(monitor_ids)
        .fetch_all(pool)
        .await;
    sites.unwrap_or_else(|error| {
        tracing::error!(
            error = %error,
            "Could not read the network sites of monitors {monitor_ids:?}, so their health does not follow at once"
        );
        Vec::new()
    })
}

/// Has the sites these monitors are at rolled up, when something other than their status says
/// whether they count: a maintenance event that holds them, say.
pub async fn roll_up_sites_of_monitors(pool: &PgPool, monitor_ids: &[Uuid]) {
    if monitor_ids.is_empty() {
        return;
    }
    let sites = sites_of_monitors(pool, monitor_ids).await;
    roll_up_sites(pool, sites).await;
}

/// Has every device these monitors watch take their status, once it changed, and its site rolled
/// up, as the sites the monitors are at themselves (`onMonitorStatusChanged`). Never fails: the
/// change of status stands whatever becomes of the devices.
pub async fn follow_monitor_status(pool: &PgPool, monitor_ids: &[Uuid]) {
    if monitor_ids.is_empty() {
        return;
    }
    let mut sites = sites_of_monitors(pool, monitor_ids).await;
    match restamp(pool, MonitorBacked::BoundTo(monitor_ids)).await {
        Ok(devices) => {
            sites.extend(
                devices
                    .into_iter()
                    .map(|(project, site, _)| (project, site)),
            );
        }
        Err(error) => tracing::error!(
            error = %error,
            "Could not give the network devices bound to monitors {monitor_ids:?} their status"
        ),
    }
    let polled: Result<Vec<(Uuid, Option<Uuid>)>, sqlx::Error> =
        sqlx::query_as(STAMP_POLLED_DEVICES_SQL)
            .bind(monitor_ids)
            .fetch_all(pool)
            .await;
    match polled {
        Ok(devices) => sites.extend(devices),
        Err(error) => tracing::error!(
            error = %error,
            "Could not give the network devices watched by monitors {monitor_ids:?} their status"
        ),
    }
    roll_up_sites(pool, sites).await;
}
