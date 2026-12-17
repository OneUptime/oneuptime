//! Whether a probe is behind: its monitors checked, or its network devices
//! polled, later than their interval (Node's `Types/Probe/ProbeBehind` and the
//! `Probe:UpdateBehind` job, OneUptime issues #9488, #9499 and #9501).
//!
//! A probe that cannot keep up does not stop: it checks what it can, the
//! oldest first, and the rest wait. So once a minute, for every connected
//! probe, the job reads when its longest-waiting check was due, by the claim's
//! own rule of what may be checked ([`oldest_waiting_check_due_at`]), and the
//! same for the network devices it polls ([`oldest_waiting_poll_due_at`]), and
//! keeps three times on the probe for each:
//!
//! - `checksLateSince`: the first reading of this spell that found a check
//!   waiting more than [`CHECK_LATE_AFTER_MS`] past its time;
//! - `checksLastLateAt`: the latest reading that found one;
//! - `checksLastLateDueAt`: when the longest-waiting check was due at that
//!   reading, so a page can say how far behind the probe is.
//!
//! The devices' are `devicePollsLateSince`, `devicePollsLastLateAt` and
//! `devicePollsLastLateDueAt`. A probe is behind once its checks (or its
//! polls) were found late at readings at least [`BEHIND_AFTER_MS`] apart, and
//! stays behind until nothing was late for [`ON_TIME_AFTER_MS`]. A probe that
//! is not connected keeps nothing: Disconnected says more.
//!
//! The probe's page, the probe lists, OneUptime Health and Probe Status
//! monitors read these times. The job writes only what changed, without hooks
//! and without `updatedAt`; a probe that falls behind or catches up has the
//! Probe Status monitors watching it evaluated at once.

use crate::probe_store::{oldest_waiting_check_due_at, oldest_waiting_poll_due_at, CONNECTED};
use crate::telemetry_monitor::ProbeStatusMonitorEvaluator;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::CronRunReport;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The job's name (`PROBE_BEHIND_JOB_NAME`).
pub const PROBE_BEHIND_JOB: &str = "Probe:UpdateBehind";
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

/// Probes one page of the job reads (`LIMIT_MAX`).
const PROBE_PAGE_SIZE: i64 = 10_000;
/// Probes one bulk write covers (`PROBE_BEHIND_BULK_CHUNK_SIZE`).
const BULK_CHUNK_SIZE: usize = 500;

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

/// One probe's write: the checks' times, the polls' times, or both, and
/// whether its Probe Status watchers are to be evaluated once it is written.
#[derive(Debug, Clone, Copy)]
struct LateWorkUpdate {
    probe_id: Uuid,
    checks: Option<LateWork>,
    device_polls: Option<LateWork>,
    is_flip: bool,
}

/// What one run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbeBehindRun {
    /// Connected probes read.
    pub read: u64,
    /// Probes whose times were written: the connected that changed, and the
    /// not connected cleared.
    pub written: u64,
    /// Probes that fell behind or caught up, whose watchers were evaluated.
    pub flipped: u64,
}

/// What the job writes, in one statement per [`BULK_CHUNK_SIZE`] probes: each
/// probe's checks' or polls' times, or both, without hooks or `updatedAt`.
const BULK_WRITE: &str = r#"UPDATE "Probe" AS p
   SET "checksLateSince" = CASE WHEN u."updateChecks" THEN u."checksLateSince" ELSE p."checksLateSince" END,
       "checksLastLateAt" = CASE WHEN u."updateChecks" THEN u."checksLastLateAt" ELSE p."checksLastLateAt" END,
       "checksLastLateDueAt" = CASE WHEN u."updateChecks" THEN u."checksLastLateDueAt" ELSE p."checksLastLateDueAt" END,
       "devicePollsLateSince" = CASE WHEN u."updatePolls" THEN u."devicePollsLateSince" ELSE p."devicePollsLateSince" END,
       "devicePollsLastLateAt" = CASE WHEN u."updatePolls" THEN u."devicePollsLastLateAt" ELSE p."devicePollsLastLateAt" END,
       "devicePollsLastLateDueAt" = CASE WHEN u."updatePolls" THEN u."devicePollsLastLateDueAt" ELSE p."devicePollsLastLateDueAt" END
   FROM unnest(
     $1::uuid[],
     $2::boolean[],
     $3::timestamptz[],
     $4::timestamptz[],
     $5::timestamptz[],
     $6::boolean[],
     $7::timestamptz[],
     $8::timestamptz[],
     $9::timestamptz[]
   ) AS u(
     "_id",
     "updateChecks",
     "checksLateSince",
     "checksLastLateAt",
     "checksLastLateDueAt",
     "updatePolls",
     "devicePollsLateSince",
     "devicePollsLastLateAt",
     "devicePollsLastLateDueAt"
   )
   WHERE p."_id" = u."_id"
     AND p."deletedAt" IS NULL"#;

async fn write_chunk(pool: &PgPool, chunk: &[LateWorkUpdate]) -> Result<(), sqlx::Error> {
    let mut ids = Vec::with_capacity(chunk.len());
    let mut update_checks = Vec::with_capacity(chunk.len());
    let mut update_polls = Vec::with_capacity(chunk.len());
    let mut checks: [Vec<Option<DateTime<Utc>>>; 3] = Default::default();
    let mut polls: [Vec<Option<DateTime<Utc>>>; 3] = Default::default();
    for update in chunk {
        ids.push(update.probe_id);
        update_checks.push(update.checks.is_some());
        update_polls.push(update.device_polls.is_some());
        for (times, work) in [
            (&mut checks, update.checks.unwrap_or_default()),
            (&mut polls, update.device_polls.unwrap_or_default()),
        ] {
            let [since, last, due] = times;
            since.push(work.late_since);
            last.push(work.last_late_at);
            due.push(work.last_late_due_at);
        }
    }
    let [checks_since, checks_last, checks_due] = checks;
    let [polls_since, polls_last, polls_due] = polls;
    sqlx::query(BULK_WRITE)
        .bind(ids)
        .bind(update_checks)
        .bind(checks_since)
        .bind(checks_last)
        .bind(checks_due)
        .bind(update_polls)
        .bind(polls_since)
        .bind(polls_last)
        .bind(polls_due)
        .execute(pool)
        .await?;
    Ok(())
}

/// Writes `updates`, a chunk at a time; a chunk that fails is written a probe
/// at a time, so one probe's failure costs no other (`writeLateWorkBatch`).
/// The probes written, and the run's report told how many failed.
async fn write_late_work(
    pool: &PgPool,
    updates: &[LateWorkUpdate],
    verb: &str,
    report: &CronRunReport,
) -> Vec<Uuid> {
    let mut written = Vec::with_capacity(updates.len());
    if updates.is_empty() {
        return written;
    }
    let mut failed = 0_u64;
    let mut first_error = None;
    for chunk in updates.chunks(BULK_CHUNK_SIZE) {
        match write_chunk(pool, chunk).await {
            Ok(()) => written.extend(chunk.iter().map(|update| update.probe_id)),
            Err(error) => {
                tracing::error!(
                    error = %error,
                    "{PROBE_BEHIND_JOB}: bulk update failed while attempting to {verb} probe behind status; falling back to per-probe updates."
                );
                for update in chunk {
                    match write_chunk(pool, std::slice::from_ref(update)).await {
                        Ok(()) => written.push(update.probe_id),
                        Err(error) => {
                            tracing::error!(
                                error = %error,
                                "{PROBE_BEHIND_JOB}: could not {verb} whether probe {} is behind; the next reading tries again.",
                                update.probe_id
                            );
                            failed += 1;
                            first_error.get_or_insert_with(|| error.to_string());
                        }
                    }
                }
            }
        }
    }
    report.partial("probes", failed, written.len() as u64, first_error);
    written
}

/// Each probe's longest-waiting due time, or `None` when the read failed: the
/// probes then keep what they had of that work this minute, and the run ends
/// failed once the rest is done (#13052).
async fn read_oldest_due_at<F>(
    work: &str,
    read: F,
    report: &CronRunReport,
) -> Option<HashMap<Uuid, Option<DateTime<Utc>>>>
where
    F: std::future::Future<Output = Result<HashMap<Uuid, Option<DateTime<Utc>>>, sqlx::Error>>,
{
    match read.await {
        Ok(oldest) => Some(oldest),
        Err(error) => {
            tracing::error!(
                error = %error,
                "{PROBE_BEHIND_JOB}: could not read how long the probes' {work} have waited; they keep what they had until the next reading."
            );
            report.failed(error.to_string());
            None
        }
    }
}

/// The connected probes after `after`, by id, with what they keep.
async fn connected_page(
    pool: &PgPool,
    after: Option<Uuid>,
) -> Result<Vec<(Uuid, ProbeBehind)>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "checksLateSince", "checksLastLateAt", "checksLastLateDueAt",
                  "devicePollsLateSince", "devicePollsLastLateAt", "devicePollsLastLateDueAt"
           FROM "Probe"
           WHERE "deletedAt" IS NULL
             AND "connectionStatus" = $1
             AND ($2::uuid IS NULL OR "_id" > $2::uuid)
           ORDER BY "_id" ASC
           LIMIT $3"#,
    )
    .bind(CONNECTED)
    .bind(after)
    .bind(PROBE_PAGE_SIZE)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| Ok((row.try_get("_id")?, ProbeBehind::from_row(row)?)))
        .collect()
}

/// The probes that are not connected and keep a lateness of either kind.
async fn not_connected_but_late(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut ids = Vec::new();
    let mut after: Option<Uuid> = None;
    loop {
        let page: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Probe"
               WHERE "deletedAt" IS NULL
                 AND ("connectionStatus" IS NULL OR "connectionStatus" <> $1)
                 AND ("checksLateSince" IS NOT NULL OR "devicePollsLateSince" IS NOT NULL)
                 AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $3"#,
        )
        .bind(CONNECTED)
        .bind(after)
        .bind(PROBE_PAGE_SIZE)
        .fetch_all(pool)
        .await?;
        let is_last = page.len() < PROBE_PAGE_SIZE as usize;
        after = page.last().copied();
        ids.extend(page);
        if is_last || after.is_none() {
            return Ok(ids);
        }
    }
}

/// What to keep of the connected probes in `page` after a reading at `now`:
/// the writes of the probes whose times changed.
fn plan_page(
    page: &[(Uuid, ProbeBehind)],
    oldest_checks: Option<&HashMap<Uuid, Option<DateTime<Utc>>>>,
    oldest_polls: Option<&HashMap<Uuid, Option<DateTime<Utc>>>>,
    now: DateTime<Utc>,
) -> Vec<LateWorkUpdate> {
    // A reading of one kind of work, or none when its read failed: the probe
    // then keeps what it had of it.
    let reading = |kept: &LateWork,
                   oldest: Option<&HashMap<Uuid, Option<DateTime<Utc>>>>,
                   id: &Uuid|
     -> Option<LateWork> {
        let due = oldest?.get(id).copied().flatten();
        let next = kept.next(LateWork::is_late(due, now), now, due);
        kept.has_changed(&next).then_some(next)
    };
    page.iter()
        .filter_map(|(id, kept)| {
            let checks = reading(&kept.checks, oldest_checks, id);
            let device_polls = reading(&kept.device_polls, oldest_polls, id);
            if checks.is_none() && device_polls.is_none() {
                return None;
            }
            let after = ProbeBehind {
                checks: checks.unwrap_or(kept.checks),
                device_polls: device_polls.unwrap_or(kept.device_polls),
            };
            Some(LateWorkUpdate {
                probe_id: *id,
                checks,
                device_polls,
                is_flip: kept.is_behind() != after.is_behind(),
            })
        })
        .collect()
}

/// One run of `Probe:UpdateBehind` at `now` (Node's `updateProbesBehind`): every
/// connected probe's lateness read and kept, the watchers of a probe that fell
/// behind or caught up evaluated, and the lateness of every probe that is not
/// connected cleared.
pub async fn update_probes_behind(
    pool: &PgPool,
    watchers: &ProbeStatusMonitorEvaluator,
    now: DateTime<Utc>,
    report: &CronRunReport,
) -> Result<ProbeBehindRun, sqlx::Error> {
    let mut run = ProbeBehindRun::default();
    let mut after: Option<Uuid> = None;
    loop {
        let page = connected_page(pool, after).await?;
        if page.is_empty() {
            break;
        }
        run.read += page.len() as u64;
        let ids: Vec<Uuid> = page.iter().map(|(id, _)| *id).collect();
        let oldest_checks = read_oldest_due_at(
            "monitor checks",
            oldest_waiting_check_due_at(pool, &ids, now),
            report,
        )
        .await;
        let oldest_polls = read_oldest_due_at(
            "network device polls",
            oldest_waiting_poll_due_at(pool, &ids, now),
            report,
        )
        .await;
        let updates = plan_page(&page, oldest_checks.as_ref(), oldest_polls.as_ref(), now);
        let written: HashSet<Uuid> = write_late_work(pool, &updates, "keep", report)
            .await
            .into_iter()
            .collect();
        run.written += written.len() as u64;
        let flipped: Vec<Uuid> = updates
            .iter()
            .filter(|update| update.is_flip && written.contains(&update.probe_id))
            .map(|update| update.probe_id)
            .collect();
        // Fell behind, or caught up: the Probe Status monitors watching it are
        // judged now, not up to a minute from now.
        for probe_id in &flipped {
            watchers
                .evaluate_monitors_watching_probe(*probe_id, now)
                .await;
        }
        run.flipped += flipped.len() as u64;
        let is_last = page.len() < PROBE_PAGE_SIZE as usize;
        after = ids.last().copied();
        if is_last {
            break;
        }
    }

    // Not connected: nothing kept, of either.
    let cleared: Vec<LateWorkUpdate> = not_connected_but_late(pool)
        .await?
        .into_iter()
        .map(|probe_id| LateWorkUpdate {
            probe_id,
            checks: Some(LateWork::default()),
            device_polls: Some(LateWork::default()),
            is_flip: false,
        })
        .collect();
    if !cleared.is_empty() {
        run.written += write_late_work(pool, &cleared, "clear", report).await.len() as u64;
    }
    Ok(run)
}

/// `Probe:UpdateBehind`, every minute.
#[derive(Debug, Clone)]
pub struct ProbeBehindExecutor {
    pool: PgPool,
    watchers: Arc<ProbeStatusMonitorEvaluator>,
}

impl ProbeBehindExecutor {
    /// Reads and writes `pool`, and evaluates a flipped probe's watchers with
    /// `watchers`.
    pub fn new(pool: PgPool, watchers: Arc<ProbeStatusMonitorEvaluator>) -> Self {
        Self { pool, watchers }
    }
}

#[async_trait]
impl DomainJobExecutor for ProbeBehindExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = now_in_ms();
        let run = update_probes_behind(&self.pool, &self.watchers, now, &ctx.report)
            .await
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: run.written,
            summary: format!(
                "{PROBE_BEHIND_JOB}: read {} connected probes, kept {} probes' lateness, and evaluated the watchers of {} that fell behind or caught up.",
                run.read, run.written, run.flipped
            ),
        })
    }
}

/// Registers [`ProbeBehindExecutor`] on `registry` under [`PROBE_BEHIND_JOB`].
pub fn register_probe_behind_executor(
    registry: &mut DomainExecutorRegistry,
    executor: Arc<ProbeBehindExecutor>,
) {
    registry.register_job(PROBE_BEHIND_JOB, executor);
}

/// The time as Node's `Date` holds it: whole milliseconds.
fn now_in_ms() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_millis(now.timestamp_millis()).unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap_or_default()
    }

    #[test]
    fn a_check_is_late_a_minute_past_its_time_and_not_before() {
        let now = at(600);
        assert!(!LateWork::is_late(None, now));
        assert!(!LateWork::is_late(Some(now - Duration::seconds(60)), now));
        assert!(LateWork::is_late(
            Some(now - Duration::milliseconds(60_001)),
            now
        ));
    }

    #[test]
    fn a_probe_is_behind_after_late_readings_55_seconds_apart_and_until_two_minutes_on_time() {
        let mut kept = LateWork::default();
        let due = Some(at(0));
        kept = kept.next(true, at(120), due);
        assert_eq!(kept.late_since, Some(at(120)));
        assert!(!kept.is_behind(), "one late reading is not behind");
        kept = kept.next(true, at(180), due);
        assert_eq!(kept.behind_since(), Some(at(120)));
        assert_eq!(kept.last_late_due_at, due);
        // On time, but not for two minutes yet: still behind.
        let on_time = kept.next(false, at(240), None);
        assert_eq!(on_time, kept);
        assert!(!kept.has_changed(&on_time));
        // Two minutes on time: cleared.
        assert_eq!(kept.next(false, at(300), None), LateWork::default());
    }

    #[test]
    fn behind_is_the_earlier_of_checks_and_polls_monitors_first() {
        let late = |since: i64, last: i64| LateWork {
            late_since: Some(at(since)),
            last_late_at: Some(at(last)),
            last_late_due_at: Some(at(since - 120)),
        };
        let probe = ProbeBehind {
            checks: late(300, 400),
            device_polls: late(100, 200),
        };
        assert_eq!(probe.behind_since(), Some(at(100)));
        assert_eq!(
            probe.behind_on(),
            vec![BEHIND_ON_MONITOR_CHECKS, BEHIND_ON_DEVICE_POLLS]
        );
        let polls_only = ProbeBehind {
            checks: late(300, 310),
            ..probe
        };
        assert_eq!(polls_only.behind_on(), vec![BEHIND_ON_DEVICE_POLLS]);
        assert!(!ProbeBehind::default().is_behind());
    }

    #[test]
    fn a_page_writes_only_what_changed_and_flags_a_flip() -> Result<(), &'static str> {
        let now = at(600);
        let behind = ProbeBehind {
            checks: LateWork {
                late_since: Some(at(400)),
                last_late_at: Some(at(540)),
                last_late_due_at: Some(at(300)),
            },
            device_polls: LateWork::default(),
        };
        let (late, steady, catching_up) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let page = vec![
            (late, ProbeBehind::default()),
            (steady, ProbeBehind::default()),
            (catching_up, behind),
        ];
        let checks: HashMap<Uuid, Option<DateTime<Utc>>> = [
            (late, Some(now - Duration::minutes(5))),
            (steady, None),
            (catching_up, None),
        ]
        .into_iter()
        .collect();
        let polls: HashMap<Uuid, Option<DateTime<Utc>>> = [late, steady, catching_up]
            .into_iter()
            .map(|id| (id, None))
            .collect();
        let updates = plan_page(&page, Some(&checks), Some(&polls), now);
        let by_id: HashMap<Uuid, &LateWorkUpdate> = updates
            .iter()
            .map(|update| (update.probe_id, update))
            .collect();
        assert!(!by_id.contains_key(&steady), "nothing changed");
        let first = by_id.get(&late).ok_or("the late probe is written")?;
        assert_eq!(first.checks.map(|work| work.late_since), Some(Some(now)));
        assert!(first.device_polls.is_none());
        assert!(!first.is_flip, "one late reading is no flip");
        // Behind, and on time for a minute: kept as it is, so not written.
        assert!(!by_id.contains_key(&catching_up));

        // Without the polls' reading, the polls are left as they were.
        let updates = plan_page(&page, Some(&checks), None, now);
        assert!(updates.iter().all(|update| update.device_polls.is_none()));

        // On time for two minutes: it caught up, a flip.
        let updates = plan_page(&page[2..], Some(&checks), Some(&polls), at(700));
        let caught_up = updates
            .first()
            .ok_or("the probe that caught up is written")?;
        assert_eq!(updates.len(), 1);
        assert!(caught_up.is_flip);
        assert_eq!(caught_up.checks, Some(LateWork::default()));
        Ok(())
    }
}
