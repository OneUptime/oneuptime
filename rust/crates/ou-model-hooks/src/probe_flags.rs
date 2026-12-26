//! Which monitors nothing checks: `Monitor.isNoProbeEnabledOnThisMonitor` (no probe is switched
//! on for it) and `Monitor.isAllProbesDisconnectedFromThisMonitor` (every one that is stopped
//! answering), worked out again for many monitors in one statement, as Node's
//! `MonitorService.refreshProbeStatus` does. Only a monitor whose flags change is written.
//!
//! With billing on, a monitor that a global probe checks keeps what it says: OneUptime Cloud
//! looks after its global probes itself.
//!
//! A job of the workers tells the owners of a monitor what changed: of one whose own probes were
//! switched or taken off ([`tell_owners`]), and of those that OneUptime gave to a probe, or whose
//! global probe registered again ([`tell_owners_of_given_monitors`]).

use crate::monitor_probe::{PROBEABLE_MONITOR_TYPES, PROBE_DISCONNECTED};
use ou_jobs::{EnqueueJob, PgJobQueue};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::collections::HashSet;
use uuid::Uuid;

/// The job that tells the owners of a monitor whether its probes check it. `ou-workers` runs it.
pub const TELL_OWNERS_OF_PROBES_JOB: &str = "Monitor:TellOwnersWhetherItsProbesCheckIt";

/// The job that tells people which of their monitors a probe checks since OneUptime gave them to
/// it, or since it registered again. `ou-workers` runs it.
pub const TELL_OWNERS_OF_GIVEN_MONITORS_JOB: &str = "Probe:TellOwnersOfTheMonitorsItWasGiven";

/// What changed about the probes of a monitor, as its owners are told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbesNews {
    /// No probe is switched on for it any more.
    NoneOn,
    /// One is switched on for it again.
    OneOn,
    /// Every one that is switched on for it stopped answering.
    NoneAnswers,
    /// One of them answers again.
    OneAnswers,
}

impl ProbesNews {
    const ALL: [Self; 4] = [
        Self::NoneOn,
        Self::OneOn,
        Self::NoneAnswers,
        Self::OneAnswers,
    ];

    /// What to tell when a monitor's flags - no probe is on, none that is on answers - were
    /// `before` and are `now`; none when nothing is new. A probe switched on that does not answer
    /// is told as that: nothing checks the monitor.
    pub fn of(before: (bool, bool), now: (bool, bool)) -> Option<Self> {
        if before == now {
            return None;
        }
        Some(match now {
            (true, _) if before.0 => return None,
            (true, _) => Self::NoneOn,
            (false, true) => Self::NoneAnswers,
            (false, false) if before.0 => Self::OneOn,
            (false, false) => Self::OneAnswers,
        })
    }

    /// Its name in the job.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoneOn => "NoneOn",
            Self::OneOn => "OneOn",
            Self::NoneAnswers => "NoneAnswers",
            Self::OneAnswers => "OneAnswers",
        }
    }

    /// The one named `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|news| news.as_str() == name)
    }
}

/// Has a worker tell the owners of `monitor_id` what changed about its probes
/// (`MonitorService.notifyOwnersWhenNoProbeIsEnabled` and `notifyOwnersProbesDisconnected`). The
/// change itself is written by now, so a failure is logged.
pub async fn tell_owners(pool: &PgPool, monitor_id: Uuid, news: ProbesNews) {
    let data = json!({ "monitorId": monitor_id, "news": news.as_str() });
    queue(pool, TELL_OWNERS_OF_PROBES_JOB, data).await;
}

/// Has a worker tell the owners of `changed`, monitors whose flags changed when OneUptime gave
/// them to `probe_id`, or when it registered again: one message for each person and project,
/// however many there are (`MonitorService.refreshProbeStatus`). Each project has a job of its
/// own, so that one that fails holds up no other. A failure is logged.
pub async fn tell_owners_of_given_monitors(
    pool: &PgPool,
    probe_id: Uuid,
    changed: &[ChangedMonitor],
) {
    let given = changed.iter().filter(|monitor| monitor.uses_probe);
    let given: Vec<Uuid> = given.map(|monitor| monitor.id).collect();
    if given.is_empty() {
        return;
    }
    let projects: Result<Vec<Vec<Uuid>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT ARRAY_AGG("_id" ORDER BY "_id") FROM "Monitor"
           WHERE "_id" = ANY($1) AND "projectId" IS NOT NULL GROUP BY "projectId""#,
    )
    .bind(&given)
    .fetch_all(pool)
    .await;
    match projects {
        Ok(projects) => {
            for monitors in projects {
                // Who was told is noted under this id, so that a job that is tried again tells
                // nobody twice.
                let change = Uuid::new_v4();
                let data =
                    json!({ "probeId": probe_id, "monitorIds": monitors, "changeId": change });
                queue(pool, TELL_OWNERS_OF_GIVEN_MONITORS_JOB, data).await;
            }
        }
        Err(error) => {
            tracing::error!(%probe_id, %error, "Could not read whose monitors a probe was given");
        }
    }
}

async fn queue(pool: &PgPool, job_name: &str, data: Value) {
    let job = EnqueueJob::new("Worker", json!({ "jobName": job_name, "data": data }));
    if let Err(error) = PgJobQueue::new(pool.clone()).enqueue(&job).await {
        tracing::error!(job_name, %error, "Could not queue what monitors' owners are told of their probes");
    }
}

/// How many monitors one statement works out.
const MONITORS_AT_ONCE: i64 = 1_000;

/// A monitor whose flags a probe changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangedMonitor {
    /// The monitor.
    pub id: Uuid,
    /// Whether the probe is switched on for it.
    pub uses_probe: bool,
    /// Whether all its probes are disconnected now, when that is what changed.
    pub all_probes_disconnected: Option<bool>,
}

/// Works out the flags of every monitor of `probe_id` again, once the probe's own row says that
/// it connected or disconnected: the monitors that changed.
pub async fn refresh_monitors_of_probe(
    pool: &PgPool,
    probe_id: Uuid,
    is_billing_enabled: bool,
) -> Result<Vec<ChangedMonitor>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    refresh_monitors_of_probe_on(&mut conn, probe_id, is_billing_enabled).await
}

/// [`refresh_monitors_of_probe`] on `conn`, in the transaction that writes the probe's row.
pub async fn refresh_monitors_of_probe_on(
    conn: &mut PgConnection,
    probe_id: Uuid,
    is_billing_enabled: bool,
) -> Result<Vec<ChangedMonitor>, sqlx::Error> {
    let mut changed = Vec::new();
    let mut after: Option<Uuid> = None;
    loop {
        let monitors: Vec<(Uuid, bool)> = sqlx::query_as(
            r#"SELECT mp."monitorId", BOOL_OR(COALESCE(mp."isEnabled", false))
               FROM "MonitorProbe" mp
               WHERE mp."probeId" = $1
                 AND mp."deletedAt" IS NULL
                 AND mp."monitorId" IS NOT NULL
                 AND ($2::uuid IS NULL OR mp."monitorId" > $2)
               GROUP BY mp."monitorId"
               ORDER BY mp."monitorId" ASC
               LIMIT $3"#,
        )
        .bind(probe_id)
        .bind(after)
        .bind(MONITORS_AT_ONCE)
        .fetch_all(&mut *conn)
        .await?;
        let Some((last, _)) = monitors.last() else {
            return Ok(changed);
        };
        after = Some(*last);
        let uses_probe: HashSet<Uuid> = monitors
            .iter()
            .filter(|(_, is_enabled)| *is_enabled)
            .map(|(id, _)| *id)
            .collect();
        let ids: Vec<Uuid> = monitors.into_iter().map(|(id, _)| id).collect();
        let written = write_flags(conn, &ids, is_billing_enabled).await?;
        changed.extend(
            written
                .into_iter()
                .map(|(id, all_probes_disconnected)| ChangedMonitor {
                    id,
                    uses_probe: uses_probe.contains(&id),
                    all_probes_disconnected,
                }),
        );
    }
}

/// Puts right the monitors that say something else than their probes do, as one that a server
/// before this one marked, or one whose probe moved while the server stopped: how many.
pub async fn put_monitor_flags_right(
    pool: &PgPool,
    is_billing_enabled: bool,
) -> Result<u64, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    let mut put_right = 0_u64;
    let mut after: Option<Uuid> = None;
    loop {
        // Those marked, and those with a probe that does not answer. Of the others only one
        // without a probe can be wrong, which the workers look for and tell its owners of.
        let monitors: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT m."_id" AS "monitorId"
               FROM "Monitor" m
               WHERE (m."isAllProbesDisconnectedFromThisMonitor" OR m."isNoProbeEnabledOnThisMonitor")
                 AND m."deletedAt" IS NULL
                 AND ($1::uuid IS NULL OR m."_id" > $1)
               UNION
               SELECT mp."monitorId"
               FROM "Probe" p
               INNER JOIN "MonitorProbe" mp ON mp."probeId" = p."_id"
               WHERE p."connectionStatus" = $2
                 AND p."deletedAt" IS NULL
                 AND mp."isEnabled"
                 AND mp."deletedAt" IS NULL
                 AND mp."monitorId" IS NOT NULL
                 AND ($1::uuid IS NULL OR mp."monitorId" > $1)
               ORDER BY "monitorId" ASC
               LIMIT $3"#,
        )
        .bind(after)
        .bind(PROBE_DISCONNECTED)
        .bind(MONITORS_AT_ONCE)
        .fetch_all(&mut *conn)
        .await?;
        let Some(last) = monitors.last() else {
            return Ok(put_right);
        };
        after = Some(*last);
        let written = write_flags(&mut conn, &monitors, is_billing_enabled).await?;
        put_right = put_right.saturating_add(u64::try_from(written.len()).unwrap_or(u64::MAX));
    }
}

/// Writes what the probes of `monitor_ids` say of them, where it is something else than what
/// they say: each monitor written, and whether all its probes are disconnected now when that
/// changed.
async fn write_flags(
    conn: &mut PgConnection,
    monitor_ids: &[Uuid],
    is_billing_enabled: bool,
) -> Result<Vec<(Uuid, Option<bool>)>, sqlx::Error> {
    sqlx::query_as(
        r#"WITH target AS (
             SELECT m."_id" AS "monitorId",
                    COALESCE(m."isNoProbeEnabledOnThisMonitor", false) AS "oldNoProbe",
                    COALESCE(m."isAllProbesDisconnectedFromThisMonitor", false) AS "oldAllDisconnected",
                    EXISTS (
                      SELECT 1
                      FROM "MonitorProbe" mp
                      WHERE mp."monitorId" = m."_id"
                        AND mp."deletedAt" IS NULL
                        AND mp."isEnabled" = true
                    ) AS "hasEnabled",
                    EXISTS (
                      SELECT 1
                      FROM "MonitorProbe" mp
                      INNER JOIN "Probe" p
                        ON p."_id" = mp."probeId"
                       AND p."deletedAt" IS NULL
                      WHERE mp."monitorId" = m."_id"
                        AND mp."deletedAt" IS NULL
                        AND mp."isEnabled" = true
                        AND p."isGlobalProbe" = true
                    ) AS "hasGlobalEnabled",
                    EXISTS (
                      SELECT 1
                      FROM "MonitorProbe" mp
                      LEFT JOIN "Probe" p
                        ON p."_id" = mp."probeId"
                       AND p."deletedAt" IS NULL
                      WHERE mp."monitorId" = m."_id"
                        AND mp."deletedAt" IS NULL
                        AND mp."isEnabled" = true
                        AND COALESCE(p."connectionStatus", '') <> $4
                    ) AS "hasNonDisconnectedEnabled"
             FROM "Monitor" m
             WHERE m."_id" = ANY($1::uuid[])
               AND m."deletedAt" IS NULL
               AND m."monitorType" = ANY($2::text[])
           ),
           calc AS (
             SELECT "monitorId",
                    "oldNoProbe",
                    NOT "hasEnabled" AS "newNoProbe",
                    "oldAllDisconnected",
                    CASE
                      WHEN NOT "hasEnabled" THEN false
                      WHEN $3::boolean AND "hasGlobalEnabled" THEN "oldAllDisconnected"
                      ELSE NOT "hasNonDisconnectedEnabled"
                    END AS "newAllDisconnected"
             FROM target
           )
           UPDATE "Monitor" AS m
           SET "isNoProbeEnabledOnThisMonitor" = calc."newNoProbe",
               "isAllProbesDisconnectedFromThisMonitor" = calc."newAllDisconnected",
               "updatedAt" = CURRENT_TIMESTAMP
           FROM calc
           WHERE m."_id" = calc."monitorId"
             AND (
               calc."oldNoProbe" IS DISTINCT FROM calc."newNoProbe"
               OR calc."oldAllDisconnected" IS DISTINCT FROM calc."newAllDisconnected"
             )
           RETURNING m."_id",
                     CASE
                       WHEN calc."oldAllDisconnected" IS DISTINCT FROM calc."newAllDisconnected"
                       THEN calc."newAllDisconnected"
                     END"#,
    )
    .bind(monitor_ids)
    .bind(PROBEABLE_MONITOR_TYPES)
    .bind(is_billing_enabled)
    .bind(PROBE_DISCONNECTED)
    .fetch_all(conn)
    .await
}
