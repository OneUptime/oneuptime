//! Whether a probe is behind: its monitors checked, or its network devices
//! polled, later than their interval (Node's `Types/Probe/ProbeBehind`,
//! OneUptime issues #9488, #9499 and #9501), and which global probes are
//! (`GlobalProbesBehind`, #9500).
//!
//! `ou_monitor::probe_behind`'s `Probe:UpdateBehind` job keeps three times
//! on every connected probe for each kind of work, by the rules here; the
//! probe's page, OneUptime Health and the master admins' Outage
//! Notifications read them by the same rules, so none disagrees about which
//! probe is behind. It is in ou-admin, whose checks read it, and
//! `ou_workers::probe_behind` names it for the jobs.

use crate::upgrade_health::behind_by_amount;
use chrono::{DateTime, Utc};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// A check that has waited this long past its check time is late.
pub const CHECK_LATE_AFTER_MS: i64 = 60 * 1000;
/// Late at readings this far apart: behind. A reading comes every minute, give
/// or take the few seconds a worker takes to pick its job up.
pub const BEHIND_AFTER_MS: i64 = 55 * 1000;
/// Nothing late for this long: on time again.
pub const ON_TIME_AFTER_MS: i64 = 2 * 60 * 1000;
/// What a probe can be behind on (`ProbeBehindWork`), as a Probe Status
/// evaluation names it.
pub const BEHIND_ON_MONITOR_CHECKS: &str = "monitorChecks";
/// See [`BEHIND_ON_MONITOR_CHECKS`].
pub const BEHIND_ON_DEVICE_POLLS: &str = "devicePolls";

/// What OneUptime keeps on a probe of one kind of its work, its monitor checks
/// or its device polls (`ProbeLateChecks`, `ProbeLateDevicePolls`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LateWork {
    /// The first reading of this spell that found the work late.
    pub late_since: Option<DateTime<Utc>>,
    /// The latest reading that found it late.
    pub last_late_at: Option<DateTime<Utc>>,
    /// When the longest-waiting piece of work was due, at that reading.
    pub last_late_due_at: Option<DateTime<Utc>>,
}

impl LateWork {
    /// Whether a reading at `now` finds the work late: its longest-waiting
    /// piece was due more than [`CHECK_LATE_AFTER_MS`] before `now`. `None`:
    /// nothing waits (`isCheckLate`).
    pub fn is_late(oldest_due_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
        oldest_due_at.is_some_and(|due| (now - due).num_milliseconds() > CHECK_LATE_AFTER_MS)
    }

    /// What to keep after a reading at `now` that found the work late or not
    /// (`next`): a late reading starts or carries on the spell, keeping when its
    /// longest-waiting piece was due; one on time keeps the spell until nothing
    /// was late for [`ON_TIME_AFTER_MS`], and then clears it.
    pub fn next(
        &self,
        is_late: bool,
        now: DateTime<Utc>,
        oldest_due_at: Option<DateTime<Utc>>,
    ) -> Self {
        if is_late {
            return Self {
                late_since: self.late_since.or(Some(now)),
                last_late_at: Some(now),
                last_late_due_at: oldest_due_at,
            };
        }
        match (self.late_since, self.last_late_at) {
            (Some(_), Some(last)) if (now - last).num_milliseconds() < ON_TIME_AFTER_MS => *self,
            _ => Self::default(),
        }
    }

    /// Whether `after` differs from what is kept, to the millisecond, so the
    /// job writes only what changed (`hasChanged`).
    pub fn has_changed(&self, after: &Self) -> bool {
        let ms = |time: Option<DateTime<Utc>>| time.map(|time| time.timestamp_millis());
        ms(self.late_since) != ms(after.late_since)
            || ms(self.last_late_at) != ms(after.last_late_at)
            || ms(self.last_late_due_at) != ms(after.last_late_due_at)
    }

    /// Since when the probe is behind on this work, or `None`: late at readings
    /// at least [`BEHIND_AFTER_MS`] apart. Read from what is kept alone, never a
    /// clock (`getBehindSince`).
    pub fn behind_since(&self) -> Option<DateTime<Utc>> {
        let (since, last) = (self.late_since?, self.last_late_at?);
        ((last - since).num_milliseconds() >= BEHIND_AFTER_MS).then_some(since)
    }

    /// Whether the probe is behind on this work.
    pub fn is_behind(&self) -> bool {
        self.behind_since().is_some()
    }

    /// How far behind the work runs, in milliseconds: how long its
    /// longest-waiting piece had waited past its time at the latest reading
    /// that found it late; none when it is not behind, or that reading was
    /// kept before OneUptime kept the due time (`getBehindByMs`).
    pub fn behind_by_ms(&self) -> Option<i64> {
        self.behind_since()?;
        let by = (self.last_late_at? - self.last_late_due_at?).num_milliseconds();
        (by > 0).then_some(by)
    }

    /// [`Self::behind_by_ms`] in English words: "6 minutes", "2 hours", "3 days".
    pub fn behind_by_in_words(&self) -> Option<String> {
        let ms = u64::try_from(self.behind_by_ms()?).ok()?;
        Some(behind_by_amount(ms).english())
    }
}

/// Everything that says whether a probe is behind: its monitor checks and its
/// network device polls (`ProbeBehindRead`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProbeBehind {
    /// Its monitors' checks.
    pub checks: LateWork,
    /// Its network devices' polls.
    pub device_polls: LateWork,
}

impl ProbeBehind {
    /// Since when the probe is behind on anything, the earlier of its checks and
    /// its polls, or `None` when it keeps up with both (`getProbeBehindSince`).
    pub fn behind_since(&self) -> Option<DateTime<Utc>> {
        match (self.checks.behind_since(), self.device_polls.behind_since()) {
            (Some(checks), Some(polls)) => Some(checks.min(polls)),
            (checks, polls) => checks.or(polls),
        }
    }

    /// Whether the probe is behind on anything (`isProbeBehind`).
    pub fn is_behind(&self) -> bool {
        self.behind_since().is_some()
    }

    /// What the probe is behind on, monitors first; empty when it keeps up
    /// (`getBehindWork`).
    pub fn behind_on(&self) -> Vec<&'static str> {
        let mut work = Vec::new();
        if self.checks.is_behind() {
            work.push(BEHIND_ON_MONITOR_CHECKS);
        }
        if self.device_polls.is_behind() {
            work.push(BEHIND_ON_DEVICE_POLLS);
        }
        work
    }

    /// What a probe row keeps of both, read by the columns' names.
    pub fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            checks: LateWork {
                late_since: row.try_get("checksLateSince")?,
                last_late_at: row.try_get("checksLastLateAt")?,
                last_late_due_at: row.try_get("checksLastLateDueAt")?,
            },
            device_polls: LateWork {
                late_since: row.try_get("devicePollsLateSince")?,
                last_late_at: row.try_get("devicePollsLastLateAt")?,
                last_late_due_at: row.try_get("devicePollsLastLateDueAt")?,
            },
        })
    }
}

/// One kind of work a global probe is behind on (`InstallationHealthProbeBehind`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalProbeBehind {
    /// The probe's id.
    pub id: Uuid,
    /// Its name, as kept: maybe blank.
    pub name: String,
    /// Since when it is behind on this work.
    pub since: DateTime<Utc>,
    /// What it is behind on: [`BEHIND_ON_MONITOR_CHECKS`] or [`BEHIND_ON_DEVICE_POLLS`].
    pub work: &'static str,
    /// How far behind, when that is known.
    pub behind_by_ms: Option<i64>,
}

/// Each probe's entries, one for each kind of work it is behind on, in the
/// order read (`GlobalProbesBehind.fromProbes`).
pub fn global_probes_behind(probes: &[(Uuid, String, ProbeBehind)]) -> Vec<GlobalProbeBehind> {
    let mut behind = Vec::new();
    for (id, name, probe) in probes {
        for work in probe.behind_on() {
            let late = if work == BEHIND_ON_DEVICE_POLLS {
                &probe.device_polls
            } else {
                &probe.checks
            };
            let Some(since) = late.behind_since() else {
                continue;
            };
            behind.push(GlobalProbeBehind {
                id: *id,
                name: name.clone(),
                since,
                work,
                behind_by_ms: late.behind_by_ms(),
            });
        }
    }
    behind
}

/// The connected global probes that are behind (`GlobalProbesBehind.read`):
/// global probes are few, so every connected one is read and judged here. A
/// probe that is not connected is never behind - Disconnected says more.
pub async fn read_global_probes_behind(
    pool: &PgPool,
) -> Result<Vec<GlobalProbeBehind>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", COALESCE("name", '') AS "name",
                  "checksLateSince", "checksLastLateAt", "checksLastLateDueAt",
                  "devicePollsLateSince", "devicePollsLastLateAt", "devicePollsLastLateDueAt"
           FROM "Probe"
           WHERE "deletedAt" IS NULL AND "isGlobalProbe" = TRUE
             AND LOWER(COALESCE("connectionStatus", '')) = 'connected'
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .fetch_all(pool)
    .await?;
    let probes = rows
        .iter()
        .map(|row| {
            Ok((
                row.try_get::<Uuid, _>("_id")?,
                row.try_get::<String, _>("name")?,
                ProbeBehind::from_row(row)?,
            ))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(global_probes_behind(&probes))
}
