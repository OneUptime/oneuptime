//! Scheduled hunts' runs (Node's `SecurityHuntScheduler`): `SecurityHunts:RunScheduledHunts`.
//!
//! Every minute the job takes the projects with a hunt due (`nextRunAt` has come), the longest
//! overdue first, eight projects at a time (Node's pool of permits), and each project's due
//! hunts in turn, the longest overdue first, while the job has time. A hunt left over is still
//! due next minute.
//!
//! One run of a hunt:
//!
//! 1. takes the events that ARRIVED since the run before stopped (`searchedUpToAt`), up to two
//!    minutes ago and no further than all of it is stored, whenever they happened within a day
//!    before (#10488): an event that lands late is counted by the first run after it arrived,
//!    once;
//! 2. counts the events its search finds among them, through the read the Events page counts
//!    with ([`count_rows_as`]: the query compiled by [`build_security_hunt_query`], the
//!    arrivals under their own key), as the person who set its schedule - their permissions,
//!    read when the run is made, so a run never sees more than its author could - with the
//!    explorers' time limit, and an exact count: a read the limit stopped is an error, never
//!    "found nothing";
//! 3. records what it found on the hunt in one compare-and-set on the schedule it was read
//!    with, so a hunt changed while it ran keeps the change and a second worker never records
//!    the same window twice;
//! 4. keeps the run in the hunt's history (`SecurityHuntRun`), only once its record holds;
//! 5. when it found events, queues the notification that tells the hunt's people and teams
//!    ([`super::notifications`]), only once its record holds: a run another worker recorded
//!    first tells nobody twice.
//!
//! A run that cannot be made records why (`lastRunError`), is kept in the history with its
//! reason, and is tried again within the hour; its window stays where it was, so the next run
//! reads what this one could not. It tells nobody.

use super::hunt::{
    is_scheduled, next_run_at, read_filters, retry_at, run_arrival, run_errors, run_window,
    SecurityHuntRunWindow, SECURITY_HUNT_RUN_DELAY_IN_SECONDS,
};
use super::notifications::HuntFound;
use super::search::{build_security_hunt_query, HuntRead};
use crate::security_arrivals::{iso, read_storing};
use crate::security_data_hooks::common::{date_text, holds_any_of, table};
use crate::security_project_turns::{give_turns_every, Turn};
use chrono::{DateTime, TimeDelta, Utc};
use ou_analytics_api::reads::{count_rows_as, CountAsError};
use ou_analytics_api::AnalyticsApiError;
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::owed_notices::OwedNotice;
use ou_db_pg::{InteractionProps, PgRow};
use ou_model_hooks::cloud_cost_report::is_project_member;
use ou_runtime::job_failures::one_failed;
use ou_schema_ir::find_ch_table;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::num::NonZeroU64;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// The job.
pub const RUN_SCHEDULED_HUNTS_JOB: &str = "SecurityHunts:RunScheduledHunts";

/// The table a run counts.
pub const SECURITY_EVENT_TABLE: &str = "SecurityEventItemV1";

/// How many projects' hunts run at once (`SECURITY_HUNTS_PROJECT_WORK.maxConcurrentProjects`).
pub const MAX_CONCURRENT_PROJECTS: usize = 8;

/// A hunt as a run reads it (`HUNT_RUN_SELECT`).
#[derive(Debug, Clone, PartialEq)]
pub struct DueHunt {
    /// The hunt.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub name: String,
    /// How often it runs.
    pub schedule: Option<String>,
    /// What it searches for.
    pub search_query: Option<String>,
    /// Its chips.
    pub filters: Option<Value>,
    /// The person its runs read as.
    pub scheduled_by_user_id: Option<Uuid>,
    /// Where the run before stopped.
    pub searched_up_to_at: Option<DateTime<Utc>>,
    /// When it was due.
    pub next_run_at: Option<DateTime<Utc>>,
}

/// What one run came to (`SecurityHuntRunOutcome`).
#[derive(Debug, Clone, PartialEq)]
pub struct SecurityHuntRunOutcome {
    /// The window the run read; `None` when there was nothing new to read.
    pub window: Option<SecurityHuntRunWindow>,
    /// How many events the search found; `None` when the run could not be made.
    pub event_count: Option<u64>,
    /// Why it could not be made, in the words the hunt shows.
    pub error: Option<&'static str>,
    /// Whether its record held: false when the hunt changed while it ran.
    pub is_recorded: bool,
    /// Whether the run is in the hunt's history.
    pub is_kept_in_history: bool,
    /// Whether its people are to be told: it found events, and its record held.
    pub is_notification_queued: bool,
}

impl SecurityHuntRunOutcome {
    fn nothing() -> Self {
        Self {
            window: None,
            event_count: None,
            error: None,
            is_recorded: false,
            is_kept_in_history: false,
            is_notification_queued: false,
        }
    }
}

/// What a pass over the due hunts did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HuntsPass {
    /// The projects with a hunt due.
    pub projects: u64,
    /// The hunts run, whatever they came to.
    pub ran: u64,
    /// The runs that found events.
    pub found: u64,
    /// The runs that could not be made.
    pub failed: u64,
    /// The due hunts left for the next minute, the job's time being up.
    pub left: u64,
}

impl HuntsPass {
    fn add(&mut self, other: Self) {
        self.ran += other.ran;
        self.found += other.found;
        self.failed += other.failed;
        self.left += other.left;
    }
}

/// Why a run could not be made, said on the hunt (Node's `SecurityHuntRunError` and
/// `describeRunError`), and whether OneUptime logs it: a run whose author cannot read is no
/// error of OneUptime's.
#[derive(Debug)]
struct RunFailure {
    message: &'static str,
    log: Option<String>,
}

impl RunFailure {
    const fn scheduler_cannot_read() -> Self {
        Self {
            message: run_errors::SCHEDULER_CANNOT_READ,
            log: None,
        }
    }

    fn of_count(error: CountAsError) -> Self {
        let message = match &error {
            CountAsError::MissingWatchlists(_) => run_errors::WATCHLIST_MISSING,
            CountAsError::Read(AnalyticsApiError::Timeout(_)) => run_errors::TIMED_OUT,
            CountAsError::Read(_) => run_errors::SEARCH_FAILED,
        };
        Self {
            message,
            log: Some(format!("{error:?}")),
        }
    }

    fn failed(error: impl std::fmt::Display) -> Self {
        Self {
            message: run_errors::SEARCH_FAILED,
            log: Some(error.to_string()),
        }
    }
}

/// Projects with at least one due scheduled hunt by `now`, the longest overdue first.
async fn projects_with_due_hunts(pool: &PgPool, now: DateTime<Utc>) -> Result<Vec<Uuid>, String> {
    sqlx::query_scalar(
        r#"SELECT "projectId" FROM "SecurityHunt"
           WHERE "deletedAt" IS NULL AND "nextRunAt" <= $1
           GROUP BY "projectId"
           ORDER BY MIN("nextRunAt") ASC, "projectId" ASC"#,
    )
    .bind(now)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("The hunts due could not be read: {error}"))
}

/// The due hunts of every project, `MAX_CONCURRENT_PROJECTS` projects at a time, the longest
/// overdue first, while `budget` lasts (`enqueueProjectsWithDueHunts`, `runDueHuntsForProject`).
/// Projects share turns via [`give_turns_every`], looking for newly due projects every minute so
/// a slow project never stalls others.
pub async fn run_due_hunts(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    budget: Duration,
) -> Result<HuntsPass, String> {
    run_due_hunts_with_look_interval(deps, now, budget, Duration::from_secs(60)).await
}

/// Same as [`run_due_hunts`] with an explicit look interval for newly due projects.
pub async fn run_due_hunts_with_look_interval(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    budget: Duration,
    look_every: Duration,
) -> Result<HuntsPass, String> {
    let Some(clickhouse) = deps.clickhouse.as_ref() else {
        return Err(
            "ClickHouse is not configured on this server, so no scheduled hunt can read the security events."
                .to_string(),
        );
    };
    let started = Instant::now();
    let deadline = started + budget;
    let time = || now + TimeDelta::from_std(started.elapsed()).unwrap_or_default();
    let run_time = || {
        let elapsed = started.elapsed();
        if elapsed < look_every {
            now
        } else {
            now + TimeDelta::from_std(elapsed).unwrap_or_default()
        }
    };
    let turns = give_turns_every(
        "SecurityHuntScheduler",
        MAX_CONCURRENT_PROJECTS,
        deadline,
        look_every,
        || projects_with_due_hunts(&deps.pool, time()),
        |project_id, turn_until| async move {
            match run_project(
                deps,
                clickhouse,
                project_id,
                run_time(),
                turn_until,
                deadline,
            )
            .await
            {
                Ok((pass, has_more)) => Turn {
                    done: (project_id, pass),
                    has_more,
                },
                Err(error) => {
                    tracing::error!("SecurityHuntScheduler: {error}");
                    one_failed("projects", &error);
                    Turn {
                        done: (project_id, HuntsPass::default()),
                        has_more: false,
                    }
                }
            }
        },
    )
    .await?;
    let mut seen_projects = HashSet::new();
    let mut pass = HuntsPass::default();
    for (project_id, turn) in turns {
        seen_projects.insert(project_id);
        pass.add(turn);
    }
    pass.projects = seen_projects.len() as u64;
    Ok(pass)
}

/// One project's turn: its due hunts, the longest overdue first, while the turn and job have time
/// (`runDueHuntsForProject`). Returns `(pass, has_more)` so a project with more due hunts after
/// its turn yields to waiting projects and rejoins the queue.
async fn run_project(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    now: DateTime<Utc>,
    turn_until: Instant,
    deadline: Instant,
) -> Result<(HuntsPass, bool), String> {
    let hunts = due_hunts(&deps.pool, project_id, now).await?;
    let mut pass = HuntsPass::default();
    let count = hunts.len() as u64;
    let mut has_more = false;
    for (index, hunt) in hunts.iter().enumerate() {
        let current = Instant::now();
        if current >= deadline {
            pass.left = count - index as u64;
            break;
        }
        if index > 0 && current >= turn_until {
            has_more = true;
            break;
        }
        let outcome = run_hunt(deps, clickhouse, hunt, now).await;
        if outcome.window.is_some() || outcome.error.is_some() {
            pass.ran += 1;
        }
        if outcome.error.is_some() {
            pass.failed += 1;
        }
        if outcome.event_count.is_some_and(|count| count > 0) {
            pass.found += 1;
        }
    }
    Ok((pass, has_more))
}

/// A project's hunts due by `now`, the longest overdue first.
pub async fn due_hunts(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<DueHunt>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "schedule", "searchQuery", "filters",
                  "scheduledByUserId", "searchedUpToAt", "nextRunAt"
           FROM "SecurityHunt"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "nextRunAt" <= $2
           ORDER BY "nextRunAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("The hunts due in project {project_id} could not be read: {error}"))?;
    rows.iter()
        .map(|row| {
            Ok(DueHunt {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                schedule: row.try_get("schedule")?,
                search_query: row.try_get("searchQuery")?,
                filters: row.try_get("filters")?,
                scheduled_by_user_id: row.try_get("scheduledByUserId")?,
                searched_up_to_at: row.try_get("searchedUpToAt")?,
                next_run_at: row.try_get("nextRunAt")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(|error| format!("A hunt due in project {project_id} could not be read: {error}"))
}

/// The read access a run uses: the person who set the schedule, as they are in the project now
/// (`getRunProps`). Somebody who has left the project, or no longer holds a role that reads
/// security events, runs nothing.
async fn run_props(pool: &PgPool, hunt: &DueHunt) -> Result<InteractionProps, RunFailure> {
    let Some(user_id) = hunt.scheduled_by_user_id else {
        return Err(RunFailure::scheduler_cannot_read());
    };
    let project = hunt.project_id.to_string();
    let props = props_of_person_in_project(pool, &user_id.to_string(), &project)
        .await
        .map_err(RunFailure::failed)?;
    let reads_events = find_ch_table(SECURITY_EVENT_TABLE)
        .is_some_and(|events| holds_any_of(&props, &project, events.read_permissions()));
    if !is_project_member(&props, &project) || !reads_events {
        return Err(RunFailure::scheduler_cannot_read());
    }
    Ok(props)
}

/// How many events a hunt's search finds among those that arrived in a run's window, read as
/// `props`, exactly (`countEvents`).
async fn count_events(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    hunt: &DueHunt,
    window: &SecurityHuntRunWindow,
    props: &InteractionProps,
) -> Result<u64, RunFailure> {
    let (after, until) = run_arrival(window);
    let query = build_security_hunt_query(
        &hunt.project_id.to_string(),
        hunt.search_query.as_deref(),
        &read_filters(hunt.filters.as_ref()),
        HuntRead::Arrived { after, until },
    );
    count_rows_as(
        clickhouse,
        &deps.pool,
        props,
        SECURITY_EVENT_TABLE,
        query,
        true,
    )
    .await
    .map_err(RunFailure::of_count)
}

/// One run of one hunt made at `now` (see the module). Never fails: what went wrong is recorded
/// on the hunt (`runHunt`).
pub async fn run_hunt(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    hunt: &DueHunt,
    now: DateTime<Utc>,
) -> SecurityHuntRunOutcome {
    let mut outcome = SecurityHuntRunOutcome::nothing();
    let schedule = hunt.schedule.as_deref();
    // A hunt taken off its schedule since it was found due runs no more.
    if !is_scheduled(schedule) {
        outcome.is_recorded = record(&deps.pool, hunt, RunRecord::OffSchedule, None).await;
        return outcome;
    }
    let storing = match read_storing(&deps.pool).await {
        Ok(storing) => storing,
        // It is still due next minute.
        Err(error) => {
            tracing::error!(hunt_id = %hunt.id, error, "SecurityHuntScheduler: a hunt waits");
            return outcome;
        }
    };
    let settle = TimeDelta::seconds(SECURITY_HUNT_RUN_DELAY_IN_SECONDS);
    let window = run_window(schedule, hunt.searched_up_to_at, storing.clock(now, settle));
    let next = next_run_at(schedule, hunt.next_run_at, now);
    // Nothing new to read yet: it is due again next interval.
    let Some(window) = window else {
        outcome.is_recorded = record(&deps.pool, hunt, RunRecord::NothingNew { next }, None).await;
        return outcome;
    };
    outcome.window = Some(window);
    if let Some((from, until)) = storing.passed(window.end_time) {
        tracing::warn!(hunt_id = %hunt.id, "SecurityHuntScheduler: some of what arrived between {} and {} was stored too late and is not counted", iso(from), iso(until));
    }

    let counted = match run_props(&deps.pool, hunt).await {
        Ok(props) => count_events(deps, clickhouse, hunt, &window, &props).await,
        Err(failure) => Err(failure),
    };
    let event_count = match counted {
        Ok(count) => count,
        Err(failure) => {
            if let Some(log) = &failure.log {
                tracing::error!(hunt_id = %hunt.id, "SecurityHuntScheduler: a hunt could not run: {log}");
            }
            outcome.error = Some(failure.message);
            // Its window stays where it was: the next run reads what this one could not.
            outcome.is_recorded = record(
                &deps.pool,
                hunt,
                RunRecord::Failed {
                    now,
                    error: failure.message,
                    retry_at: retry_at(schedule, now),
                },
                None,
            )
            .await;
            if outcome.is_recorded {
                outcome.is_kept_in_history =
                    keep_in_history(deps, hunt, &window, None, Some(failure.message)).await;
            }
            return outcome;
        }
    };
    outcome.event_count = Some(event_count);
    let owed = NonZeroU64::new(event_count).map(|event_count| {
        let found = HuntFound {
            project_id: hunt.project_id,
            hunt_id: hunt.id,
            event_count,
            window,
        };
        found.of_the_run()
    });
    outcome.is_recorded = record(
        &deps.pool,
        hunt,
        RunRecord::Ran {
            now,
            event_count,
            window,
            next,
        },
        owed.as_ref(),
    )
    .await;
    if outcome.is_recorded {
        outcome.is_notification_queued = owed.is_some();
        outcome.is_kept_in_history =
            keep_in_history(deps, hunt, &window, Some(event_count), None).await;
    }
    outcome
}

/// What a run writes on its hunt.
#[derive(Debug, Clone, Copy)]
enum RunRecord {
    /// Taken off its schedule: no next run.
    OffSchedule,
    /// Nothing new to read: due again next interval.
    NothingNew { next: Option<DateTime<Utc>> },
    /// It could not be made: why, and when it is tried again.
    Failed {
        now: DateTime<Utc>,
        error: &'static str,
        retry_at: Option<DateTime<Utc>>,
    },
    /// It ran: what it found, and its window moved on.
    Ran {
        now: DateTime<Utc>,
        event_count: u64,
        window: SecurityHuntRunWindow,
        next: Option<DateTime<Utc>>,
    },
}

/// The run's record on its hunt, written only if the hunt still has the schedule it was read
/// with - its next run and its window's start - and without moving `updatedAt`
/// (`compareAndSetColumnsByIdWithoutHooks`): a hunt someone changed while it ran keeps the
/// change. What people are owed of the run is written with it. Whether it held; never fails.
async fn record(
    pool: &PgPool,
    hunt: &DueHunt,
    write: RunRecord,
    owed: Option<&OwedNotice>,
) -> bool {
    // The hunt, and the schedule it was read with: `$1` to `$3`, bound first.
    const HELD: &str = r#" WHERE "_id" = $1
        AND "nextRunAt" IS NOT DISTINCT FROM $2
        AND "searchedUpToAt" IS NOT DISTINCT FROM $3"#;
    let set = match write {
        RunRecord::OffSchedule => r#""nextRunAt" = NULL"#,
        RunRecord::NothingNew { .. } => r#""nextRunAt" = $4"#,
        RunRecord::Failed { .. } => r#""lastRunAt" = $4, "lastRunError" = $5, "nextRunAt" = $6"#,
        RunRecord::Ran { .. } => {
            r#""lastRunAt" = $4, "lastRunEventCount" = $5, "lastRunError" = NULL,
               "searchedUpToAt" = $6, "nextRunAt" = $7,
               "lastFoundAt" = CASE WHEN $8 THEN $6 ELSE "lastFoundAt" END,
               "lastFoundSinceAt" = CASE WHEN $8 THEN $9 ELSE "lastFoundSinceAt" END,
               "lastFoundEventCount" = CASE WHEN $8 THEN $5 ELSE "lastFoundEventCount" END"#
        }
    };
    let sql = format!(r#"UPDATE "SecurityHunt" SET {set}{HELD}"#);
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(hunt.id)
        .bind(hunt.next_run_at)
        .bind(hunt.searched_up_to_at);
    match write {
        RunRecord::OffSchedule => {}
        RunRecord::NothingNew { next } => query = query.bind(next),
        RunRecord::Failed {
            now,
            error,
            retry_at,
        } => query = query.bind(now).bind(error).bind(retry_at),
        RunRecord::Ran {
            now,
            event_count,
            window,
            next,
        } => {
            query = query
                .bind(now)
                .bind(i32::try_from(event_count).unwrap_or(i32::MAX))
                .bind(window.end_time)
                .bind(next)
                .bind(event_count > 0)
                .bind(window.start_time);
        }
    }
    let recorded = async {
        let mut transaction = pool.begin().await?;
        let is_held = query.execute(&mut *transaction).await?.rows_affected() == 1;
        if let Some(owed) = owed.filter(|_| is_held) {
            owed.write_on(&mut transaction).await?;
        }
        transaction.commit().await?;
        Ok::<bool, sqlx::Error>(is_held)
    };
    match recorded.await {
        Ok(is_held) => is_held,
        Err(error) => {
            tracing::error!(hunt_id = %hunt.id, error = %error, "SecurityHuntScheduler: could not record a run of a hunt");
            false
        }
    }
}

/// One run in the hunt's history: the window it read, and what it found there or why it could
/// not, written as OneUptime through the records' service (`keepInHistory`). Written once its
/// record has held, so a window is kept once however many workers read it. Never fails: a run
/// whose history could not be written is still recorded on its hunt.
async fn keep_in_history(
    deps: &ExecutorDeps,
    hunt: &DueHunt,
    window: &SecurityHuntRunWindow,
    event_count: Option<u64>,
    error: Option<&str>,
) -> bool {
    let Ok(runs) = table("SecurityHuntRun") else {
        return false;
    };
    let mut row = PgRow::new();
    row.insert("projectId".into(), json!(hunt.project_id.to_string()));
    row.insert("securityHuntId".into(), json!(hunt.id.to_string()));
    row.insert("windowStartAt".into(), json!(date_text(window.start_time)));
    row.insert("windowEndAt".into(), json!(date_text(window.end_time)));
    if let Some(count) = event_count {
        row.insert("eventCount".into(), json!(count));
    }
    if let Some(error) = error {
        row.insert("error".into(), json!(error));
    }
    match deps
        .service
        .create(runs, row, &InteractionProps::root(), Vec::new())
        .await
    {
        Ok(_) => true,
        Err(error) => {
            tracing::error!(hunt_id = %hunt.id, error = %error, "SecurityHuntScheduler: could not keep a run of a hunt in its history");
            false
        }
    }
}
