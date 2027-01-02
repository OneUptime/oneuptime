//! Removing the discovered devices nothing sees any more (OneUptime issue #6389), as Node's
//! `NetworkDeviceDiscovery:AgeOutDiscoveredDevices` job removes them through
//! `Utils/NetworkDevice/DiscoveredDeviceAgeOut`.
//!
//! The Discovered Devices list is every `NetworkEndpoint` row of a project. A row not seen for
//! the project's `discoveredDeviceRetentionInDays` (30 days unless a Project Owner or Admin
//! picked another of the choices, 0 for never) is soft deleted, with its Hide from map
//! preference, a project at a time, a batch at a time. What stays, however long it is not
//! seen: a device a live, unarchived device of the project monitors by MAC; a classified one,
//! one a person added or changed, and one never seen; and the devices of a switch, router or
//! access point that has seen nothing for a day while it is still in OneUptime.
//!
//! Hourly, and a bounded amount of work a run: the projects due a page at a time, at most
//! [`MAX_AGE_OUT_BATCHES_PER_PROJECT`] batches of [`AGE_OUT_BATCH_SIZE`] each, and no new
//! project or batch once [`age_out_time_budget`] is spent. Every statement is Node's, past the
//! records' hooks: OneUptime's own bookkeeping.

use super::error_message;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Node's name of the job.
pub const AGE_OUT_DISCOVERED_DEVICES: &str = "NetworkDeviceDiscovery:AgeOutDiscoveredDevices";

/// How long a project may keep a device it no longer sees: the setting's choices
/// (`DISCOVERED_DEVICE_RETENTION_CHOICES_IN_DAYS`). Only a project set to one of them has
/// devices removed; 0 (`KEEP_EVERY_DISCOVERED_DEVICE`) keeps every one.
pub const DISCOVERED_DEVICE_RETENTION_CHOICES_IN_DAYS: [i32; 7] = [7, 14, 30, 60, 90, 180, 365];

/// The shortest a project may keep a device it no longer sees
/// (`MIN_DISCOVERED_DEVICE_RETENTION_IN_DAYS`).
pub const MIN_DISCOVERED_DEVICE_RETENTION_IN_DAYS: i32 = 7;

/// Rows one statement removes, at most (`AGE_OUT_BATCH_SIZE`).
pub const AGE_OUT_BATCH_SIZE: i64 = 1000;

/// Statements one project gets in one run, at most (`MAX_AGE_OUT_BATCHES_PER_PROJECT`).
pub const MAX_AGE_OUT_BATCHES_PER_PROJECT: usize = 20;

/// Projects read at a time (`AGE_OUT_PROJECTS_PER_PAGE`).
pub const AGE_OUT_PROJECTS_PER_PAGE: i64 = 100;

/// How lately a switch must have seen anything for the devices it saw to be aged
/// (`AGE_OUT_REPORTING_WINDOW_MS`): a day of silence is an outage, not a quiet hour.
pub fn age_out_reporting_window() -> Duration {
    Duration::days(1)
}

/// What a run may spend starting work (`AGE_OUT_TIME_BUDGET_MS`). The job's own time limit is
/// two minutes longer, so a statement already running finishes.
pub fn age_out_time_budget() -> Duration {
    Duration::minutes(8)
}

/// Projects that remove devices and hold at least one live device last seen before their own
/// cut-off, after `after` when it is given, in id order (`buildDueProjectsStatement`), with
/// its parameters numbered as Node numbers them: `$1` the time, `$2` the shortest choice,
/// then `after`, then the limit. Days that are no choice count as the longest one: any number
/// may be stored, and a cut-off PostgreSQL has no date for would fail the whole page.
fn due_projects_statement(after: bool) -> String {
    let [.., longest] = DISCOVERED_DEVICE_RETENTION_CHOICES_IN_DAYS;
    let cut_off = format!(
        r#"$1::timestamptz - make_interval(days => LEAST(p."discoveredDeviceRetentionInDays", {longest})::int)"#
    );
    let mut filters = vec![
        r#"p."deletedAt" IS NULL"#.to_string(),
        r#"p."discoveredDeviceRetentionInDays" >= $2"#.to_string(),
    ];
    let limit = if after {
        filters.push(r#"p."_id" > $3::uuid"#.to_string());
        "$4"
    } else {
        "$3"
    };
    format!(
        r#"SELECT p."_id"::text AS "projectId", p."discoveredDeviceRetentionInDays" AS "retentionInDays"
FROM "Project" p
WHERE {filters}
  AND EXISTS (
    SELECT 1
    FROM "NetworkEndpoint" e
    WHERE e."projectId" = p."_id"
      AND e."deletedAt" IS NULL
      AND e."coarseLastSeenAt" < {cut_off}
      AND e."lastSeenAt" < {cut_off}
  )
ORDER BY p."_id" ASC
LIMIT {limit}"#,
        filters = filters.join("\n  AND ")
    )
}

/// The devices of project `$1` that saw any of its endpoints at or after `$2`
/// (`buildReportingDevicesStatement`).
const REPORTING_DEVICES: &str = r#"SELECT DISTINCT e."attachedNetworkDeviceId"::text AS "deviceId"
FROM "NetworkEndpoint" e
WHERE e."projectId" = $1::uuid
  AND e."deletedAt" IS NULL
  AND e."coarseLastSeenAt" > $2::timestamptz - interval '24 hours'
  AND e."lastSeenAt" >= $2::timestamptz"#;

/// One batch of project `$1`'s devices due, removed at `$5`: the oldest first, at most `$4`,
/// with their Hide from map preferences (`buildAgeOutStatement`). Answers how many of each.
const AGE_OUT_BATCH: &str = r#"WITH monitored AS (
  SELECT DISTINCT regexp_replace(lower(COALESCE(d."macAddress", '')), '[^0-9a-f]', '', 'g') AS "macKey"
  FROM "NetworkDevice" d
  WHERE d."projectId" = $1::uuid
    AND d."deletedAt" IS NULL
    AND COALESCE(d."isArchived", false) = false
    AND length(regexp_replace(lower(COALESCE(d."macAddress", '')), '[^0-9a-f]', '', 'g')) = 12
),
due AS (
  SELECT e."_id"
  FROM "NetworkEndpoint" e
  LEFT JOIN "NetworkDevice" o ON o."_id" = e."attachedNetworkDeviceId"
  WHERE e."projectId" = $1::uuid
    AND e."deletedAt" IS NULL
    AND e."coarseLastSeenAt" < $2::timestamptz
    AND e."lastSeenAt" < $2::timestamptz
    AND COALESCE(btrim(e."classification"), '') = ''
    AND e."editedAt" IS NULL
    AND e."createdByUserId" IS NULL
    AND (
      o."_id" IS NULL
      OR o."deletedAt" IS NOT NULL
      OR COALESCE(o."isArchived", false) = true
      OR e."attachedNetworkDeviceId" = ANY($3::uuid[])
    )
    AND NOT EXISTS (
      SELECT 1 FROM monitored m
      WHERE m."macKey" = regexp_replace(lower(COALESCE(e."macAddress", '')), '[^0-9a-f]', '', 'g')
    )
  ORDER BY e."lastSeenAt" ASC, e."_id" ASC
  LIMIT $4
),
removed AS (
  UPDATE "NetworkEndpoint" t
  SET "deletedAt" = $5::timestamptz, "updatedAt" = $5::timestamptz
  FROM due
  WHERE t."_id" = due."_id"
    AND t."deletedAt" IS NULL
    AND t."lastSeenAt" < $2::timestamptz
    AND COALESCE(btrim(t."classification"), '') = ''
    AND t."editedAt" IS NULL
    AND t."createdByUserId" IS NULL
  RETURNING t."_id"
),
unhidden AS (
  DELETE FROM "NetworkTopologySuppression" s
  USING removed r
  WHERE s."projectId" = $1::uuid
    AND s."nodeKey" = 'endpoint:' || r."_id"::text
  RETURNING s."_id"
)
SELECT
  (SELECT COUNT(*) FROM removed)::int AS "removed",
  (SELECT COUNT(*) FROM unhidden)::int AS "unhidden""#;

/// One project with devices due, and how long it keeps a device it no longer sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueProject {
    pub project_id: Uuid,
    pub retention_in_days: i32,
}

/// One page of the projects due, and where the next page starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueProjectsPage {
    pub projects: Vec<DueProject>,
    /// After the last project the page read, whether or not it is worked on; `None` when the
    /// page was not full.
    pub next_after_project_id: Option<Uuid>,
}

/// What one project's age-out removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AgeOutResult {
    /// Devices removed from the list.
    pub removed: u64,
    /// Hide from map preferences removed with them.
    pub unhidden: u64,
}

/// What a run did (`DiscoveredDeviceAgeOutSummary`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AgeOutSummary {
    /// Devices removed from the list.
    pub removed: u64,
    /// Hide from map preferences removed with them.
    pub unhidden: u64,
    /// Projects that had devices due, and were worked on.
    pub projects: u64,
    /// Projects whose work failed: logged, and tried again next run.
    pub failed_projects: u64,
    /// The time budget ran out before every project due was worked on.
    pub is_cut_short: bool,
}

/// Every project due, as far as `budget` goes from the first reading of `now`, the clock. One
/// project's failure is logged and the rest go on: it is tried again next run
/// (`DiscoveredDeviceAgeOut.run`).
pub async fn run(
    pool: &PgPool,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    budget: Duration,
) -> Result<AgeOutSummary, sqlx::Error> {
    let started_at = now();
    let is_out_of_time = || now() - started_at >= budget;
    let mut summary = AgeOutSummary::default();
    let mut after = None;
    loop {
        let page = find_due_projects(pool, now(), after).await?;
        for project in &page.projects {
            if is_out_of_time() {
                summary.is_cut_short = true;
                return Ok(summary);
            }
            summary.projects += 1;
            match age_out_project(pool, project, now, &is_out_of_time).await {
                Ok(result) => {
                    summary.removed += result.removed;
                    summary.unhidden += result.unhidden;
                }
                Err(err) => {
                    summary.failed_projects += 1;
                    tracing::error!(
                        "Discovered devices: removing the devices project {} no longer sees failed. It is tried again next run.",
                        project.project_id
                    );
                    tracing::error!("{}", error_message(&err));
                }
            }
        }
        match page.next_after_project_id {
            Some(next) => after = Some(next),
            None => return Ok(summary),
        }
    }
}

/// One page of the projects due as of `now`, after `after` (`findDueProjects`). Only a
/// project's own setting, one of the choices, removes anything.
pub async fn find_due_projects(
    pool: &PgPool,
    now: DateTime<Utc>,
    after: Option<Uuid>,
) -> Result<DueProjectsPage, sqlx::Error> {
    let sql = due_projects_statement(after.is_some());
    let mut query = sqlx::query_as::<_, (String, i32)>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(now)
        .bind(MIN_DISCOVERED_DEVICE_RETENTION_IN_DAYS);
    if let Some(after) = after {
        query = query.bind(after);
    }
    let rows = query
        .bind(AGE_OUT_PROJECTS_PER_PAGE)
        .fetch_all(pool)
        .await?;
    let full = i64::try_from(rows.len()).unwrap_or(i64::MAX) >= AGE_OUT_PROJECTS_PER_PAGE;
    let next_after_project_id = rows
        .last()
        .filter(|_| full)
        .and_then(|(project_id, _)| Uuid::parse_str(project_id).ok());
    let projects = rows
        .iter()
        .filter_map(|(project_id, days)| {
            let project_id = Uuid::parse_str(project_id).ok()?;
            DISCOVERED_DEVICE_RETENTION_CHOICES_IN_DAYS
                .contains(days)
                .then_some(DueProject {
                    project_id,
                    retention_in_days: *days,
                })
        })
        .collect();
    Ok(DueProjectsPage {
        projects,
        next_after_project_id,
    })
}

/// One project's devices due, a batch at a time, up to [`MAX_AGE_OUT_BATCHES_PER_PROJECT`],
/// no batch after the first once `is_out_of_time` (`ageOutProject`).
pub async fn age_out_project(
    pool: &PgPool,
    project: &DueProject,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    is_out_of_time: &(dyn Fn() -> bool + Send + Sync),
) -> Result<AgeOutResult, sqlx::Error> {
    let mut result = AgeOutResult::default();
    if project.retention_in_days < MIN_DISCOVERED_DEVICE_RETENTION_IN_DAYS {
        return Ok(result);
    }
    let started = now();
    let seen_before = ou_tz::earlier(
        started,
        Duration::try_days(i64::from(project.retention_in_days)),
    );
    let reporting: Vec<Uuid> = sqlx::query_scalar::<_, Option<String>>(REPORTING_DEVICES)
        .bind(project.project_id)
        .bind(started - age_out_reporting_window())
        .fetch_all(pool)
        .await?
        .into_iter()
        .filter_map(|device_id| Uuid::parse_str(&device_id?).ok())
        .collect();
    for batch in 0..MAX_AGE_OUT_BATCHES_PER_PROJECT {
        if batch > 0 && is_out_of_time() {
            break;
        }
        let (removed, unhidden): (i32, i32) = sqlx::query_as(AGE_OUT_BATCH)
            .bind(project.project_id)
            .bind(seen_before)
            .bind(&reporting)
            .bind(AGE_OUT_BATCH_SIZE)
            .bind(now())
            .fetch_one(pool)
            .await?;
        let removed = u64::try_from(removed).unwrap_or(0);
        result.removed += removed;
        result.unhidden += u64::try_from(unhidden).unwrap_or(0);
        // A batch short of full leaves nothing due behind it.
        if removed < AGE_OUT_BATCH_SIZE.unsigned_abs() {
            break;
        }
    }
    Ok(result)
}

/// What the job logs of a run that removed anything or had a project fail.
pub fn summary_line(summary: &AgeOutSummary) -> String {
    let failures = if summary.failed_projects > 0 {
        format!(
            "; {} failed and are tried again next run",
            summary.failed_projects
        )
    } else {
        String::new()
    };
    let cut_short = if summary.is_cut_short {
        "; the rest wait for the next run"
    } else {
        ""
    };
    format!(
        "Discovered devices: removed {} not seen for their project's retention ({} Hide from map preferences with them) across {} projects{failures}{cut_short}.",
        summary.removed, summary.unhidden, summary.projects
    )
}

/// Puts `NetworkDeviceDiscovery:AgeOutDiscoveredDevices` on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        AGE_OUT_DISCOVERED_DEVICES,
        Arc::new(AgeOutDiscoveredDevices { deps: deps.clone() }),
    );
}

/// Runs `NetworkDeviceDiscovery:AgeOutDiscoveredDevices` ([`run`]) with its own time budget,
/// as Node's job does: the run's deadline is the time limit, two minutes past the budget.
#[derive(Debug)]
struct AgeOutDiscoveredDevices {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for AgeOutDiscoveredDevices {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let ran = run(&self.deps.pool, &Utc::now, age_out_time_budget()).await;
        let summary = ran.map_err(|err| {
            tracing::error!("Discovered devices: removing the devices no longer seen failed.");
            failed(err)
        })?;
        let line = summary_line(&summary);
        if summary.removed > 0 || summary.failed_projects > 0 {
            tracing::info!("{line}");
        }
        // A run in which a project failed ends as failed, once every other project was worked
        // on (#13052).
        ctx.report.partial(
            "projects",
            summary.failed_projects,
            summary.projects - summary.failed_projects,
            None,
        );
        Ok(JobExecutionResult {
            records_processed: summary.removed,
            summary: line,
        })
    }
}
