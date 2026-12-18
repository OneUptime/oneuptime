//! Which global probes stopped reporting, and what they leave of their
//! monitors (#14998, the Node release's `GlobalProbesDisconnectedReader`,
//! #12953). OneUptime Health's `global-probes` check counts their monitors
//! here, and the master admins' Outage Notifications read the probes here
//! each time they look: one reader, so the two never disagree about which
//! probe stopped.
//!
//! Every global probe is read - they are few - with whether it is Connected
//! and when it last reported, as `Probe:UpdateConnectionStatus` keeps them.
//! For those Disconnected that reported once, one grouped statement counts
//! the monitors a probe would be handed now, by the probes' own rule
//! (enabled on it, not archived, paused or deleted, of a project that is
//! served), and those no other Connected probe - global or the project's
//! own - is enabled on. A probe that never reported has not stopped: nobody
//! started it yet. A row left behind - no monitor, and silent for longer
//! than `globalProbeLeftBehindAfterMs` - is left out, so it never nags.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::health_catalogue::catalogue;

/// The subscription statuses of a project that is served
/// (`SubscriptionStatusUtil.getActiveSubscriptionStatuses`).
const ACTIVE_SUBSCRIPTION_STATUSES: [&str; 3] = ["active", "trialing", "past_due"];

/// A global probe that stopped reporting (`DisconnectedGlobalProbe`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisconnectedGlobalProbe {
    /// Its id.
    pub id: Uuid,
    /// Its name, as kept: maybe blank.
    pub name: String,
    /// When it last reported.
    pub last_alive: DateTime<Utc>,
    /// The monitors it is enabled on that a probe would check now.
    pub monitors: u64,
    /// Of those, the ones no other Connected probe is enabled on.
    pub unchecked: u64,
}

/// A global probe that is Connected (`ReportingGlobalProbe`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportingGlobalProbe {
    /// Its id.
    pub id: Uuid,
    /// Its name, as kept: maybe blank.
    pub name: String,
}

/// The global probes, as they stand (`GlobalProbesDisconnected`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GlobalProbesDisconnected {
    /// Each global probe that reported once and is Disconnected now, but for
    /// a row left behind.
    pub disconnected: Vec<DisconnectedGlobalProbe>,
    /// Each global probe that is Connected now.
    pub reporting: Vec<ReportingGlobalProbe>,
}

/// How long a Disconnected global probe no monitor uses is said to have
/// stopped before it is a row left behind (`GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS`).
pub fn left_behind_after() -> Duration {
    Duration::milliseconds(
        i64::try_from(catalogue().limits.global_probe_left_behind_after_ms).unwrap_or(i64::MAX),
    )
}

/// A row left behind (`isLeftBehind`): no monitor uses it, and it last
/// reported longer ago than [`left_behind_after`].
pub fn is_left_behind(monitors: u64, last_alive: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    monitors == 0 && now - last_alive > left_behind_after()
}

/// Of each probe in `ids`, the monitors it is enabled on that a probe would
/// be handed now, and of those the ones no other Connected probe is enabled
/// on (`GLOBAL_PROBES_DISCONNECTED_STATEMENT`). A probe with none has no row.
pub async fn monitors_of_probes(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<BTreeMap<Uuid, (u64, u64)>, sqlx::Error> {
    let statuses: Vec<String> = ACTIVE_SUBSCRIPTION_STATUSES
        .iter()
        .map(ToString::to_string)
        .collect();
    let rows = sqlx::query(
        r#"
        SELECT
          "monitorsOfProbe"."probeId" AS "probeId",
          COUNT(*)::int8 AS "monitors",
          COUNT(*) FILTER (WHERE "monitorsOfProbe"."isUnchecked")::int8 AS "unchecked"
        FROM (
          SELECT DISTINCT
            mp."probeId",
            mp."monitorId",
            NOT EXISTS (
              SELECT 1
              FROM "MonitorProbe" other_row
              INNER JOIN "Probe" other_probe
                ON other_probe."_id" = other_row."probeId"
              WHERE other_row."monitorId" = mp."monitorId"
                AND other_row."probeId" <> mp."probeId"
                AND other_row."isEnabled" = true
                AND other_row."deletedAt" IS NULL
                AND other_probe."deletedAt" IS NULL
                AND other_probe."connectionStatus" = 'connected'
            ) AS "isUnchecked"
          FROM "MonitorProbe" mp
          INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
          INNER JOIN "Project" p ON mp."projectId" = p."_id"
          WHERE mp."probeId" = ANY($1::uuid[])
            AND mp."isEnabled" = true
            AND mp."deletedAt" IS NULL
            AND m."isArchived" = false
            AND m."disableActiveMonitoring" = false
            AND m."disableActiveMonitoringBecauseOfManualIncident" = false
            AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
            AND m."deletedAt" IS NULL
            AND p."deletedAt" IS NULL
            AND p."isBlocked" = false
            AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
            AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))
        ) AS "monitorsOfProbe"
        GROUP BY "monitorsOfProbe"."probeId"
        "#,
    )
    .bind(ids)
    .bind(&statuses)
    .fetch_all(pool)
    .await?;
    let mut counts = BTreeMap::new();
    for row in rows {
        let id: Uuid = row.try_get("probeId")?;
        let monitors = u64::try_from(row.try_get::<i64, _>("monitors")?.max(0)).unwrap_or(0);
        let unchecked = u64::try_from(row.try_get::<i64, _>("unchecked")?.max(0)).unwrap_or(0);
        counts.insert(id, (monitors, unchecked));
    }
    Ok(counts)
}

/// The global probes as they stand at `now` (`GlobalProbesDisconnectedReader.read`):
/// those Connected, and those Disconnected that reported once with what they
/// leave of their monitors, but for a row left behind. The statement runs
/// only when one is Disconnected.
pub async fn read_global_probes_disconnected(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<GlobalProbesDisconnected, sqlx::Error> {
    let rows: Vec<(Uuid, String, String, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"
        SELECT "_id", COALESCE("name", '') AS "name",
               LOWER(COALESCE("connectionStatus", '')) AS "connectionStatus", "lastAlive"
        FROM "Probe"
        WHERE "deletedAt" IS NULL AND "isGlobalProbe" = TRUE
        ORDER BY "createdAt" ASC, "_id" ASC
        "#,
    )
    .fetch_all(pool)
    .await?;
    let mut reporting = Vec::new();
    let mut stopped: Vec<(Uuid, String, DateTime<Utc>)> = Vec::new();
    for (id, name, connection, last_alive) in rows {
        match (connection.as_str(), last_alive) {
            ("connected", _) => reporting.push(ReportingGlobalProbe { id, name }),
            // One that never reported has not stopped: nobody started it yet.
            ("disconnected", Some(last_alive)) => stopped.push((id, name, last_alive)),
            _ => {}
        }
    }
    if stopped.is_empty() {
        return Ok(GlobalProbesDisconnected {
            disconnected: Vec::new(),
            reporting,
        });
    }
    let ids: Vec<Uuid> = stopped.iter().map(|(id, _, _)| *id).collect();
    let counts = monitors_of_probes(pool, &ids).await?;
    let disconnected = stopped
        .into_iter()
        .map(|(id, name, last_alive)| {
            let (monitors, unchecked) = counts.get(&id).copied().unwrap_or((0, 0));
            DisconnectedGlobalProbe {
                id,
                name,
                last_alive,
                monitors,
                unchecked: unchecked.min(monitors),
            }
        })
        .filter(|probe| !is_left_behind(probe.monitors, probe.last_alive, now))
        .collect();
    Ok(GlobalProbesDisconnected {
        disconnected,
        reporting,
    })
}
