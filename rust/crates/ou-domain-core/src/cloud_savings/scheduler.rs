//! Off-hours schedules (Node's `CloudOffHoursScheduler.ts`), every five minutes
//! (`CloudSavings:RunOffHoursSchedules`).
//!
//! When working hours end (or on its first run outside them) a schedule stops each
//! non-production instance and database its tag picks; when they begin it starts again exactly
//! what it stopped. A start that fails is tried again in every run while they last (`starts`);
//! what was started once is left as people leave it. What it stopped is started again even when
//! the schedule is switched off (in its working hours) or deleted (at once). It never stops
//! what is production, or what nothing says is not.
//!
//! A schedule's last run is kept on it (`lastRunAt`, `lastRunSummary`): whether its hours were
//! running, what it picked, stopped, started and skipped, its hours this month and its next
//! change, which the Schedules page shows. One that is switched on, or given others to stop,
//! has no last run from then on (`CloudOffHoursScheduleHooks`): its next run is its first.

use super::environment::{self, HoldReason};
use super::hours::{is_within_working_hours, next_change, OffHours};
use super::runner::{
    clamp_text, is_kind_allowed, savings_access, Engine, LONG_TEXT, ORIGIN_SCHEDULE, SHORT_TEXT,
    STATUS_APPLIED, STATUS_APPLYING, STATUS_EXPIRED, STATUS_FAILED, STEP_LEASE,
};
use super::target::{read_resource_target, Target, AWS, AZURE, GCP};
use chrono::{DateTime, Datelike, TimeZone, Utc};
use ou_model_hooks::off_hours::DEFAULT_TIMEZONE;
use ou_runtime::job_failures::one_failed;
use ou_workers::execution::JobDeadline;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

/// The resource types a schedule stops, and the change it makes to each.
pub const RESOURCE_TYPES: [(&str, &str, &str); 4] = [
    (AWS, "AWS::EC2::Instance", "StopInstance"),
    (AWS, "AWS::RDS::DBInstance", "StopDatabase"),
    (AZURE, "Microsoft.Compute/virtualMachines", "StopInstance"),
    (GCP, "gce_instance", "StopInstance"),
];

/// The resources a schedule reads in one run, at most.
pub const MAX_RESOURCES: usize = 500;
/// The enabled schedules run in one pass, at most.
pub const SCHEDULES_PER_RUN: i64 = 200;

/// Why a schedule leaves a resource it picks running (`CloudOffHoursSkipReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SkipReason {
    /// The resource is production.
    Production,
    /// Nothing says it is not production.
    EnvironmentNotKnown,
    /// Only its OneUptime labels say it is not production.
    OnlyLabelsSayNonProduction,
    /// Its connection does not let OneUptime stop it, or OneUptime cannot name it.
    SavingsActionsOff,
}

impl SkipReason {
    /// The stored word (`CloudOffHoursSkipReason`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Production => "Production",
            Self::EnvironmentNotKnown => "EnvironmentNotKnown",
            Self::OnlyLabelsSayNonProduction => "OnlyLabelsSayNonProduction",
            Self::SavingsActionsOff => "SavingsActionsOff",
        }
    }
}

/// What a schedule's run kept, for its page (`CloudOffHoursRunSummary`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    /// Whether its working hours are running.
    pub running_now: bool,
    /// The resources its tag picked.
    pub matched: u64,
    /// Stopped in this run.
    pub stopped: u64,
    /// Started again in this run.
    pub started: u64,
    /// Left running: production.
    pub skipped_production: u64,
    /// Left running: nothing says they are not production.
    pub skipped_not_known: u64,
    /// Left running: their connection does not let OneUptime stop them.
    pub skipped_no_access: u64,
    /// In working hours: what could not be started yet. Outside them: stops that failed in
    /// this run.
    pub failed: u64,
    /// The hours its stops stand for this month.
    pub hours_this_month: f64,
    /// When its hours next turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_change_at: Option<String>,
}

/// A schedule, as its run reads it.
#[derive(Debug, Clone)]
pub struct Schedule {
    /// The schedule.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Whether it is on.
    pub is_enabled: bool,
    /// The one account it reads, if one.
    pub cloud_account_id: Option<Uuid>,
    /// The tag that picks resources.
    pub tag_key: String,
    /// The value it must have.
    pub tag_value: String,
    /// Its time zone.
    pub timezone: String,
    /// Its working days.
    pub working_days: Option<Value>,
    /// When working hours start.
    pub start_time: String,
    /// When they stop.
    pub stop_time: String,
    /// Whether it stops instances.
    pub stops_instances: bool,
    /// Whether it stops databases.
    pub stops_databases: bool,
    /// Its last run, if it ran since it was made, switched on or given others to stop.
    pub last_run: Option<LastRun>,
    /// The version of its row, which every change of it moves on.
    pub version: Option<i32>,
}

/// What a schedule's last run left on it.
#[derive(Debug, Clone, PartialEq)]
pub struct LastRun {
    /// When it ran.
    pub at: DateTime<Utc>,
    /// What it kept (`lastRunSummary`).
    pub summary: Map<String, Value>,
}

impl LastRun {
    /// Whether it was in the break from working hours that `now` is in, so what the schedule
    /// picks has been stopped. A summary with no `runningNow` is of the release that did not run
    /// schedules: it was in none.
    fn was_in_this_break(&self, hours: &OffHours<'_>, now: DateTime<Utc>) -> bool {
        self.summary.get("runningNow") == Some(&Value::Bool(false))
            && next_change(hours, self.at).is_none_or(|(turn, _)| turn > now)
    }

    /// A number of its summary, 0 when it has none.
    fn count(&self, key: &str) -> u64 {
        self.summary
            .get(key)
            .and_then(Value::as_f64)
            .filter(|count| count.is_finite() && *count > 0.0)
            .map_or(0, |count| count as u64)
    }
}

const SCHEDULE_COLUMNS: &str = r#""_id", "projectId", "isEnabled", "cloudAccountId", "tagKey",
    "tagValue", "timezone", "workingDays", "startTime", "stopTime", "stopsInstances",
    "stopsDatabases", "lastRunAt", "lastRunSummary", "version""#;

impl Schedule {
    fn from_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        let last_run_at: Option<DateTime<Utc>> = row.try_get("lastRunAt")?;
        let last_run_summary: Option<Value> = row.try_get("lastRunSummary")?;
        Ok(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            is_enabled: row.try_get("isEnabled")?,
            cloud_account_id: row.try_get("cloudAccountId")?,
            tag_key: row.try_get("tagKey")?,
            tag_value: row.try_get("tagValue")?,
            timezone: row.try_get("timezone")?,
            working_days: row.try_get("workingDays")?,
            start_time: row.try_get("startTime")?,
            stop_time: row.try_get("stopTime")?,
            stops_instances: row.try_get("stopsInstances")?,
            stops_databases: row.try_get("stopsDatabases")?,
            last_run: last_run_at.map(|at| LastRun {
                at,
                summary: match last_run_summary {
                    Some(Value::Object(summary)) => summary,
                    _ => Map::new(),
                },
            }),
            version: row.try_get("version")?,
        })
    }

    /// Its hours.
    pub fn hours(&self) -> OffHours<'_> {
        OffHours {
            timezone: if self.timezone.is_empty() {
                DEFAULT_TIMEZONE
            } else {
                &self.timezone
            },
            working_days: self.working_days.as_ref(),
            start_time: &self.start_time,
            stop_time: &self.stop_time,
        }
    }
}

/// A resource a schedule's tag picks, and what the schedule does with it.
#[derive(Debug, Clone)]
pub struct Picked {
    /// The resource.
    pub resource_id: Uuid,
    /// Its name, else its id in its cloud.
    pub name: String,
    /// Its cloud.
    pub provider: String,
    /// Its type.
    pub resource_type: String,
    /// Its region.
    pub region: String,
    /// Its id in its cloud.
    pub provider_resource_id: String,
    /// The change the schedule makes to it.
    pub kind: &'static str,
    /// Where the change is made, when OneUptime can name it.
    pub target: Option<Target>,
    /// What every sign says (labels included): what the page shows.
    pub environment: environment::Environment,
    /// Its account: `(id, connection)`.
    pub account_id: Uuid,
    /// The connection the account is read through.
    pub connection_id: Option<Uuid>,
    /// Why it is left running, if it is.
    pub skip_reason: Option<SkipReason>,
}

/// What a schedule picks now.
#[derive(Debug, Clone, Default)]
pub struct Picks {
    /// The resources.
    pub picked: Vec<Picked>,
    /// Whether there were more than [`MAX_RESOURCES`].
    pub is_capped: bool,
}

/// Why a schedule leaves a resource running (`getCloudOffHoursEnvironmentSkip`).
pub fn environment_skip(readings: &environment::Readings) -> Option<SkipReason> {
    environment::hold_reason(readings).map(|reason| match reason {
        HoldReason::Production => SkipReason::Production,
        HoldReason::OnlyLabelsSayNonProduction => SkipReason::OnlyLabelsSayNonProduction,
        HoldReason::EnvironmentNotKnown => SkipReason::EnvironmentNotKnown,
    })
}

/// The first moment of the month `at` is in, in UTC.
pub(super) fn start_of_utc_month(at: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(at.year(), at.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(at)
}

/// The hours an off-hours stop counts this month: the part of it since the 1st, ended or
/// standing (`getCloudSavingsScheduledHoursThisMonth`).
pub fn scheduled_hours_this_month(
    applied_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> f64 {
    let from = applied_at.max(start_of_utc_month(now));
    let to = ended_at.map_or(now, |ended| ended.min(now));
    let hours = (to - from).num_milliseconds() as f64 / 3_600_000.0;
    ((hours * 100.0).round() / 100.0).max(0.0)
}

impl Engine {
    /// Every enabled schedule, run; then the stops whose schedule went, started. Returns
    /// how many schedules (and left stops) acted.
    pub async fn run_all_schedules(
        &self,
        now: DateTime<Utc>,
        deadline: Option<&JobDeadline>,
    ) -> Result<u64, sqlx::Error> {
        let due: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "projectId" FROM "CloudOffHoursSchedule"
               WHERE "isEnabled" = TRUE AND "deletedAt" IS NULL
               ORDER BY "lastRunAt" ASC NULLS FIRST, "_id" ASC
               LIMIT $1"#,
        )
        .bind(SCHEDULES_PER_RUN)
        .fetch_all(&self.pool)
        .await?;
        let mut acted = 0u64;
        for (id, project_id) in due {
            if deadline.is_some_and(JobDeadline::has_passed) {
                break;
            }
            // Read as its turn comes: the stops of those before it may have taken minutes.
            let ran = match load_schedule(&self.pool, id, project_id).await {
                Ok(Some(schedule)) => self.run_schedule(&schedule, now, deadline).await,
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            };
            match ran {
                Ok(Some(summary)) if summary.stopped > 0 || summary.started > 0 => acted += 1,
                Ok(_) => {}
                Err(error) => {
                    tracing::error!("Off-hours schedule {id} could not run: {error}");
                    one_failed("off-hours schedules", &error);
                }
            }
        }
        match self.start_left_stops(now, deadline).await {
            Ok(started) => acted += started,
            Err(error) => {
                tracing::error!(
                    "Off-hours schedules: stops whose schedule went could not be started: {error}"
                );
                one_failed("off-hours schedules", &error);
            }
        }
        if let Err(error) = self.tell_owners_started_again(now).await {
            tracing::error!(
                "Off-hours schedules: owners could not be told what runs again: {error}"
            );
            one_failed("notices to owners", &error);
        }
        Ok(acted)
    }

    /// The stops whose schedule is gone, and those of schedules switched off whose working
    /// hours run now, started again. Those that have waited longest since they were made, or
    /// since they could not be started, come first. Returns how many were started.
    pub async fn start_left_stops(
        &self,
        now: DateTime<Utc>,
        deadline: Option<&JobDeadline>,
    ) -> Result<u64, sqlx::Error> {
        let orphans: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT a."_id" FROM "CloudSavingsAction" a
               LEFT JOIN "CloudOffHoursSchedule" s ON s."_id" = a."cloudOffHoursScheduleId"
               WHERE a."deletedAt" IS NULL
                 AND a."origin" = 'Schedule'
                 AND a."status" = 'Applied'
                 AND (a."cloudOffHoursScheduleId" IS NULL OR s."_id" IS NULL
                      OR s."deletedAt" IS NOT NULL)
               ORDER BY a."updatedAt" ASC
               LIMIT $1"#,
        )
        .bind(MAX_RESOURCES as i64)
        .fetch_all(&self.pool)
        .await?;
        let mut started = self.start_stops(&orphans, now, deadline).await?;
        // A schedule stays switched off for good: only those with something to start are read,
        // and all of them, as others may wait for their hours.
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {SCHEDULE_COLUMNS} FROM "CloudOffHoursSchedule"
               JOIN (SELECT "cloudOffHoursScheduleId", MIN("updatedAt") AS "waitingSince"
                     FROM "CloudSavingsAction"
                     WHERE "origin" = 'Schedule' AND "status" = 'Applied'
                       AND "deletedAt" IS NULL
                     GROUP BY "cloudOffHoursScheduleId") stops
                 ON "cloudOffHoursScheduleId" = "_id"
               WHERE "isEnabled" = FALSE AND "deletedAt" IS NULL
               ORDER BY "waitingSince" ASC"#
        )))
        .fetch_all(&self.pool)
        .await?;
        for row in rows {
            let schedule = Schedule::from_row(&row)?;
            if !is_within_working_hours(&schedule.hours(), now) {
                continue;
            }
            let stops = self.read_stops(&schedule).await?;
            started += self.start_stops(&stops, now, deadline).await?;
        }
        Ok(started)
    }

    /// The stops a schedule made that still stand; those that have waited longest since they
    /// were made, or since they could not be started, come first.
    async fn read_stops(&self, schedule: &Schedule) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "CloudSavingsAction"
               WHERE "projectId" = $1 AND "cloudOffHoursScheduleId" = $2
                 AND "origin" = 'Schedule' AND "status" = 'Applied'
                 AND "deletedAt" IS NULL
               ORDER BY "updatedAt" ASC
               LIMIT $3"#,
        )
        .bind(schedule.project_id)
        .bind(schedule.id)
        .bind(MAX_RESOURCES as i64)
        .fetch_all(&self.pool)
        .await
    }

    /// Claims each stop to be started again, and takes its first step at once. Returns how many
    /// were started.
    async fn start_stops(
        &self,
        stops: &[Uuid],
        now: DateTime<Utc>,
        deadline: Option<&JobDeadline>,
    ) -> Result<u64, sqlx::Error> {
        let mut started = 0u64;
        for id in stops {
            if deadline.is_some_and(JobDeadline::has_passed) {
                break;
            }
            if !self.claim_start(*id, now).await? {
                continue;
            }
            if let Err(error) = self.advance(*id, now).await {
                tracing::error!("Cloud savings: action {id} could not be started: {error}");
                one_failed("cloud savings actions", &error);
            }
            let is_started: Option<bool> = sqlx::query_scalar(
                r#"SELECT "status" IN ('Ended', 'Undoing') AND "failureMessage" IS NULL
                   FROM "CloudSavingsAction" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
            if is_started == Some(true) {
                started += 1;
            }
        }
        Ok(started)
    }

    /// What the schedule stopped and could not start again yet.
    async fn count_not_started(&self, schedule: &Schedule) -> Result<u64, sqlx::Error> {
        let not_started: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "CloudSavingsAction"
               WHERE "cloudOffHoursScheduleId" = $1 AND "origin" = 'Schedule'
                 AND "status" IN ('Applied', 'Undoing') AND "failureMessage" IS NOT NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(schedule.id)
        .fetch_one(&self.pool)
        .await?;
        Ok(u64::try_from(not_started).unwrap_or(0))
    }

    /// What a schedule's tag picks now, and what it does with each.
    pub async fn pick(&self, schedule: &Schedule) -> Result<Picks, sqlx::Error> {
        pick(&self.pool, schedule).await
    }

    /// Runs one schedule: stops when its working hours end, and while they run starts what it
    /// stopped and could not start yet.
    pub async fn run_schedule(
        &self,
        schedule: &Schedule,
        now: DateTime<Utc>,
        deadline: Option<&JobDeadline>,
    ) -> Result<Option<RunSummary>, sqlx::Error> {
        // A schedule switched off is start_left_stops' to finish.
        if !schedule.is_enabled {
            return Ok(None);
        }
        let hours = schedule.hours();
        let running_now = is_within_working_hours(&hours, now);
        let last_run = schedule.last_run.as_ref();
        let last_count = |key: &str| last_run.map_or(0, |last| last.count(key));
        let mut summary = RunSummary {
            running_now,
            matched: last_count("matched"),
            skipped_production: last_count("skippedProduction"),
            skipped_not_known: last_count("skippedNotKnown"),
            skipped_no_access: last_count("skippedNoAccess"),
            ..RunSummary::default()
        };
        let has_stopped = last_run.is_some_and(|last| last.was_in_this_break(&hours, now));
        // Working hours ended since its last run, or it has none: stop.
        if !running_now && !has_stopped {
            self.stop_picked(schedule, &mut summary, now).await?;
        }
        if running_now {
            let stops = self.read_stops(schedule).await?;
            summary.started = self.start_stops(&stops, now, deadline).await?;
            summary.failed = self.count_not_started(schedule).await?;
        }
        summary.hours_this_month = self.hours_this_month(schedule.id, now).await?;
        summary.next_change_at = next_change(&hours, now)
            .map(|(at, _)| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        // Changed while it ran, a schedule may have begun anew: its next run reads it as it is.
        sqlx::query(
            r#"UPDATE "CloudOffHoursSchedule"
               SET "lastRunAt" = $2, "lastRunSummary" = $3,
                   "updatedAt" = $2, "version" = "version" + 1
               WHERE "_id" = $1 AND "version" IS NOT DISTINCT FROM $4"#,
        )
        .bind(schedule.id)
        .bind(now)
        .bind(serde_json::to_value(&summary).unwrap_or_else(|_| json!({})))
        .bind(schedule.version)
        .execute(&self.pool)
        .await?;
        Ok(Some(summary))
    }

    /// Whether the schedule is on, and as it was read. Once it is not, its run leaves the rest to
    /// the next one, which reads it anew.
    async fn is_as_read(&self, schedule: &Schedule) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "CloudOffHoursSchedule"
                   WHERE "_id" = $1 AND "version" IS NOT DISTINCT FROM $2
                     AND "isEnabled" = TRUE AND "deletedAt" IS NULL)"#,
        )
        .bind(schedule.id)
        .bind(schedule.version)
        .fetch_one(&self.pool)
        .await
    }

    async fn stop_picked(
        &self,
        schedule: &Schedule,
        summary: &mut RunSummary,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let picks = self.pick(schedule).await?;
        summary.matched = picks.picked.len() as u64;
        summary.skipped_production = 0;
        summary.skipped_not_known = 0;
        summary.skipped_no_access = 0;
        for entry in picks.picked {
            match entry.skip_reason {
                Some(SkipReason::Production) => {
                    summary.skipped_production += 1;
                    continue;
                }
                // Nothing a schedule reads says it is not production: labels alone do not.
                Some(SkipReason::EnvironmentNotKnown | SkipReason::OnlyLabelsSayNonProduction) => {
                    summary.skipped_not_known += 1;
                    continue;
                }
                Some(SkipReason::SavingsActionsOff) => {
                    summary.skipped_no_access += 1;
                    continue;
                }
                None => {}
            }
            let Some(target) = entry.target.as_ref() else {
                summary.skipped_no_access += 1;
                continue;
            };
            let busy: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "CloudSavingsAction"
                   WHERE "projectId" = $1 AND "cloudResourceId" = $2 AND "deletedAt" IS NULL
                     AND ("status" IN ('Applying', 'Undoing')
                          OR ("status" = 'Applied' AND "origin" = 'Schedule'))
                   LIMIT 1"#,
            )
            .bind(schedule.project_id)
            .bind(entry.resource_id)
            .fetch_optional(&self.pool)
            .await?;
            if busy.is_some() {
                continue;
            }
            if !self.is_as_read(schedule).await? {
                return Ok(());
            }
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "CloudSavingsAction"
                   ("_id", "version", "createdAt", "updatedAt", "projectId", "cloudAccountId",
                    "cloudConnectionId", "cloudResourceId", "cloudOffHoursScheduleId",
                    "provider", "kind", "status", "origin", "environment", "resourceId",
                    "resourceName", "resourceType", "region", "finalSnapshot", "undo",
                    "monthlySavings", "currency", "target", "progress", "undoProgress",
                    "nextStepAt", "createdByActorType")
                   VALUES ($1, 1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
                           $14, $15, $16, FALSE, 'Undoable', 0, 'USD', $17, '{}'::jsonb,
                           '{}'::jsonb, $18, 'System')"#,
            )
            .bind(id)
            .bind(now)
            .bind(schedule.project_id)
            .bind(entry.account_id)
            .bind(entry.connection_id)
            .bind(entry.resource_id)
            .bind(schedule.id)
            .bind(&entry.provider)
            .bind(entry.kind)
            .bind(STATUS_APPLYING)
            .bind(ORIGIN_SCHEDULE)
            .bind(entry.environment.as_str())
            .bind(clamp_text(&entry.provider_resource_id, LONG_TEXT))
            .bind(clamp_text(
                if entry.name.is_empty() {
                    &target.id
                } else {
                    &entry.name
                },
                SHORT_TEXT,
            ))
            .bind(clamp_text(&entry.resource_type, SHORT_TEXT))
            .bind(clamp_text(&entry.region, SHORT_TEXT))
            .bind(serde_json::to_value(target).unwrap_or_else(|_| json!({})))
            // Leased to this run, which takes its first step now: the step job takes it
            // only if this run dies before finishing it.
            .bind(now + STEP_LEASE)
            .execute(&self.pool)
            .await?;
            if let Err(error) = self.advance(id, now).await {
                tracing::error!("Cloud savings: action {id} could not be stopped: {error}");
                one_failed("cloud savings actions", &error);
            }
            let Some((status, environment)) = self.status_of(id).await? else {
                continue;
            };
            if status == STATUS_FAILED {
                summary.failed += 1;
            } else if status == STATUS_APPLIED || status == STATUS_APPLYING {
                summary.stopped += 1;
            } else if status == STATUS_EXPIRED && environment != "NonProduction" {
                if environment == "Production" {
                    summary.skipped_production += 1;
                } else {
                    summary.skipped_not_known += 1;
                }
            }
        }
        Ok(())
    }

    /// The hours the schedule's stops stand for this month, ended or standing.
    pub async fn hours_this_month(
        &self,
        schedule_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<f64, sqlx::Error> {
        let stops = sqlx::query(
            r#"SELECT "appliedAt", "endedAt" FROM "CloudSavingsAction"
               WHERE "cloudOffHoursScheduleId" = $1 AND "deletedAt" IS NULL
                 AND "status" IN ('Applied', 'Undoing', 'Ended')
                 AND ("endedAt" IS NULL OR "endedAt" > $2)"#,
        )
        .bind(schedule_id)
        .bind(start_of_utc_month(now))
        .fetch_all(&self.pool)
        .await?;
        let mut hours = 0.0;
        for stop in stops {
            let applied_at: Option<DateTime<Utc>> = stop.try_get("appliedAt")?;
            let ended_at: Option<DateTime<Utc>> = stop.try_get("endedAt")?;
            if let Some(applied_at) = applied_at {
                hours += scheduled_hours_this_month(applied_at, ended_at, now);
            }
        }
        Ok((hours * 10.0_f64).round() / 10.0)
    }
}

/// What a schedule's tag picks now, and what it does with each: what it stops when its
/// working hours end, and what it leaves running and why (its preview).
pub async fn pick(pool: &PgPool, schedule: &Schedule) -> Result<Picks, sqlx::Error> {
    let accounts = sqlx::query(
        r#"SELECT "_id", "provider", "accountId", "environment", "cloudConnectionId"
           FROM "CloudAccount"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND ($2::uuid IS NULL OR "_id" = $2)
           LIMIT 1000"#,
    )
    .bind(schedule.project_id)
    .bind(schedule.cloud_account_id)
    .fetch_all(pool)
    .await?;
    let mut account_by_key: HashMap<String, (Uuid, String, Option<Uuid>)> = HashMap::new();
    for row in &accounts {
        let id: Uuid = row.try_get("_id")?;
        let provider: String = row.try_get("provider")?;
        let account_id: String = row.try_get("accountId")?;
        let environment: String = row.try_get("environment")?;
        let connection: Option<Uuid> = row.try_get("cloudConnectionId")?;
        account_by_key.insert(
            format!("{provider}|{}", account_id.to_lowercase()),
            (id, environment, connection),
        );
    }
    let types: Vec<&str> = RESOURCE_TYPES
        .iter()
        .filter(|(_, _, kind)| {
            if *kind == "StopDatabase" {
                schedule.stops_databases
            } else {
                schedule.stops_instances
            }
        })
        .map(|(_, resource_type, _)| *resource_type)
        .collect();
    if types.is_empty() || accounts.is_empty() {
        return Ok(Picks::default());
    }
    let tag_key = schedule.tag_key.trim().to_lowercase();
    let tag_value = schedule.tag_value.trim().to_string();
    // The tag is matched in the database first (so a project with many instances is
    // read past its first few thousand), then exactly as Node matches it.
    let resources = sqlx::query(
        r#"SELECT "_id", "name", "cloudProvider", "cloudResourceType", "cloudAccountId",
                  "cloudRegion", "providerResourceId", "cloudTags"
           FROM "CloudResource"
           WHERE "projectId" = $1 AND "isArchived" = FALSE AND "deletedAt" IS NULL
             AND "cloudResourceType" = ANY($2)
             AND jsonb_typeof("cloudTags") = 'object'
             AND EXISTS (
                 SELECT 1 FROM jsonb_each("cloudTags") t
                 WHERE lower(regexp_replace(t.key, '^\s+|\s+$', '', 'g')) = $3
                   AND jsonb_typeof(t.value) = 'string'
                   AND regexp_replace(t.value #>> '{}', '^\s+|\s+$', '', 'g') = $4
             )
           ORDER BY "_id" ASC
           LIMIT $5"#,
    )
    .bind(schedule.project_id)
    .bind(&types)
    .bind(&tag_key)
    .bind(&tag_value)
    .bind((MAX_RESOURCES * 4) as i64)
    .fetch_all(pool)
    .await?;
    let ids: Vec<Uuid> = resources
        .iter()
        .filter_map(|row| row.try_get::<Uuid, _>("_id").ok())
        .collect();
    let label_rows = sqlx::query(
        r#"SELECT crl."cloudResourceId", l."name" FROM "CloudResourceLabel" crl
           INNER JOIN "Label" l ON l."_id" = crl."labelId"
           WHERE crl."cloudResourceId" = ANY($1) AND l."deletedAt" IS NULL"#,
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    let mut labels: HashMap<Uuid, Vec<String>> = HashMap::new();
    for row in label_rows {
        let resource: Uuid = row.try_get("cloudResourceId")?;
        let name: Option<String> = row.try_get("name")?;
        labels.entry(resource).or_default().extend(name);
    }
    // The accounts' connections, as they read now: (settings, whether on).
    let connection_ids: Vec<Uuid> = account_by_key
        .values()
        .filter_map(|(_, _, connection)| *connection)
        .collect();
    let mut connections: HashMap<Uuid, (Option<Value>, bool)> = HashMap::new();
    for row in sqlx::query(
        r#"SELECT "_id", "config", "isEnabled" FROM "CloudConnection"
           WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(&connection_ids)
    .bind(schedule.project_id)
    .fetch_all(pool)
    .await?
    {
        connections.insert(
            row.try_get("_id")?,
            (row.try_get("config")?, row.try_get("isEnabled")?),
        );
    }
    let mut picks = Picks::default();
    for row in resources {
        let tags: Map<String, Value> = row
            .try_get::<Option<Value>, _>("cloudTags")?
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let value = tags
            .iter()
            .find(|(key, _)| key.trim().to_lowercase() == tag_key)
            .and_then(|(_, value)| value.as_str());
        if value.map(str::trim) != Some(tag_value.as_str()) {
            continue;
        }
        let provider: String = row
            .try_get::<Option<String>, _>("cloudProvider")?
            .unwrap_or_default();
        let cloud_account: String = row
            .try_get::<Option<String>, _>("cloudAccountId")?
            .unwrap_or_default();
        let Some((account_id, account_environment, connection_id)) = account_by_key
            .get(&format!("{provider}|{}", cloud_account.to_lowercase()))
            .cloned()
        else {
            // A resource of another account than the schedule's.
            continue;
        };
        if picks.picked.len() >= MAX_RESOURCES {
            picks.is_capped = true;
            return Ok(picks);
        }
        let resource_id: Uuid = row.try_get("_id")?;
        let resource_type: String = row
            .try_get::<Option<String>, _>("cloudResourceType")?
            .unwrap_or_default();
        let kind = RESOURCE_TYPES
            .iter()
            .find(|(_, t, _)| *t == resource_type)
            .map(|(_, _, kind)| *kind)
            .unwrap_or("StopInstance");
        let names = labels.get(&resource_id).cloned().unwrap_or_default();
        let readings =
            environment::readings(Some(&tags), Some(account_environment.as_str()), &names);
        let allowed = connection_id
            .and_then(|id| connections.get(&id))
            .is_some_and(|(config, enabled)| {
                *enabled && is_kind_allowed(savings_access(config.as_ref()), kind)
            });
        let region: String = row
            .try_get::<Option<String>, _>("cloudRegion")?
            .unwrap_or_default();
        let provider_resource_id: String = row
            .try_get::<Option<String>, _>("providerResourceId")?
            .unwrap_or_default();
        let target =
            read_resource_target(&provider, &provider_resource_id, &region, &cloud_account);
        let skip_reason = environment_skip(&readings).or(if !allowed || target.is_none() {
            Some(SkipReason::SavingsActionsOff)
        } else {
            None
        });
        let name: String = row.try_get("name")?;
        picks.picked.push(Picked {
            resource_id,
            name: if name.is_empty() {
                provider_resource_id.clone()
            } else {
                name
            },
            provider,
            resource_type,
            region,
            provider_resource_id,
            kind,
            target,
            environment: readings.reading.environment,
            account_id,
            connection_id,
            skip_reason,
        });
    }
    Ok(picks)
}

/// The schedule `id` of `project_id`, unless it was deleted.
pub async fn load_schedule(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
) -> Result<Option<Schedule>, sqlx::Error> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {SCHEDULE_COLUMNS} FROM "CloudOffHoursSchedule"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(Schedule::from_row).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn hours_this_month_count_from_the_first() {
        let now = at("2026-12-16T12:00:00Z");
        assert_eq!(
            scheduled_hours_this_month(at("2026-11-30T18:00:00Z"), None, now),
            15.0 * 24.0 + 12.0
        );
        assert_eq!(
            scheduled_hours_this_month(
                at("2026-12-15T19:00:00Z"),
                Some(at("2026-12-16T08:00:00Z")),
                now
            ),
            13.0
        );
        assert_eq!(
            scheduled_hours_this_month(at("2026-12-17T00:00:00Z"), None, now),
            0.0
        );
    }

    #[test]
    fn a_break_lasts_until_working_hours_run_again() {
        let hours = |stop_time| OffHours {
            timezone: DEFAULT_TIMEZONE,
            working_days: None,
            start_time: "08:00",
            stop_time,
        };
        let run = |at: DateTime<Utc>, summary: Value| LastRun {
            at,
            summary: summary.as_object().cloned().unwrap_or_default(),
        };
        let friday_evening = at("2026-12-18T20:00:00Z");
        let (saturday, monday_evening) = (at("2026-12-19T12:00:00Z"), at("2026-12-21T20:00:00Z"));
        let stopped = run(friday_evening, json!({"runningNow": false}));
        assert!(stopped.was_in_this_break(&hours("19:00"), saturday));
        // Monday's working hours ran since, and by hours that end later so did Friday's.
        assert!(!stopped.was_in_this_break(&hours("19:00"), monday_evening));
        assert!(!stopped.was_in_this_break(&hours("21:00"), saturday));
        // A run in working hours, and one that does not say, stopped nothing.
        for summary in [json!({"runningNow": true}), json!({"status": "evaluated"})] {
            assert!(!run(friday_evening, summary).was_in_this_break(&hours("19:00"), saturday));
        }
    }

    #[test]
    fn the_summary_is_written_with_nodes_keys() {
        let summary = RunSummary {
            running_now: true,
            next_change_at: Some("2026-12-16T19:00:00.000Z".to_string()),
            ..RunSummary::default()
        };
        let value = serde_json::to_value(&summary).unwrap_or_default();
        assert_eq!(value["runningNow"], json!(true));
        assert_eq!(value["skippedNoAccess"], json!(0));
        assert_eq!(value["hoursThisMonth"], json!(0.0));
        assert_eq!(value["nextChangeAt"], json!("2026-12-16T19:00:00.000Z"));
    }
}
