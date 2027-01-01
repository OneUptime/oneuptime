//! The schedule that each workflow with the Schedule trigger runs by, and when it runs next, in
//! `ou_workflow_schedules` (#17506). Node had them in its queue, whose job for a workflow's next run
//! stayed there until somebody took it, and stayed as it was while the schedule could not be read.

use chrono::{DateTime, Utc};
use ou_db_pg::{one_of_many, StoredJson};
use ou_model_hooks::cron::CronExpression;
use sqlx::{FromRow, PgPool, Row as _};
use uuid::Uuid;

use crate::scheduler::schedule_named;
use crate::workflow_store::workflow_graph;

/// A workflow that a schedule starts: it is on, not archived, and has the Schedule trigger
/// (`isScheduleLive`).
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledWorkflow {
    /// Its id.
    pub id: String,
    /// Its project.
    pub project_id: String,
    /// Its schedule as it was saved, which may name variables. None where it names no schedule.
    pub schedule: Option<String>,
    /// Whether its schedule reads no global variable, as it runs with more than the default
    /// permissions.
    pub withholds_global_variables: bool,
    /// When it was last saved.
    pub saved_at: DateTime<Utc>,
    /// The schedule it runs by.
    pub kept: KeptSchedule,
}

/// The schedule that a workflow runs by. The default is that of a workflow with none yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeptSchedule {
    /// The last one that could be read, with its variables filled in.
    pub schedule: Option<String>,
    /// The first of its times that the workflow has not run for yet. None where none comes.
    pub next_run_at: Option<DateTime<Utc>>,
    /// Why the schedule as it is saved now cannot be read, as the workflow's logs say.
    pub unread: Option<String>,
}

impl KeptSchedule {
    /// The schedule, read.
    pub(crate) fn cron(&self) -> Option<CronExpression> {
        let schedule = self.schedule.as_deref()?;
        CronExpression::parse_as_shown(schedule).ok()
    }
}

/// A row as [`FIND_SQL`] reads it.
type Row = (
    Uuid,
    String,
    Option<StoredJson>,
    Option<StoredJson>,
    bool,
    DateTime<Utc>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<String>,
);

/// Which workflows a schedule starts.
const IS_LIVE: &str = r#"workflow."triggerId" = 'schedule' AND workflow."isEnabled"
    AND NOT workflow."isArchived" AND workflow."deletedAt" IS NULL"#;

/// The graph is large, and read only where the schedule is nowhere else: in a workflow saved before
/// its trigger's settings had a column of their own.
const FIND_SQL: &str = r#"SELECT workflow."_id", workflow."projectId"::text,
    workflow."triggerArguments",
    CASE WHEN btrim(COALESCE(workflow."triggerArguments" ->> 'schedule', '')) = ''
        THEN workflow."graph" END,
    workflow."runAs" NOT IN ('', 'Default'), workflow."updatedAt",
    kept."schedule", kept."next_run_at", kept."unread"
    FROM "Workflow" AS workflow
    LEFT JOIN "ou_workflow_schedules" AS kept ON kept."workflow_id" = workflow."_id""#;

fn scheduled_workflow(row: Row) -> ScheduledWorkflow {
    let (id, project_id, arguments, graph, withholds, saved_at, schedule, next_run_at, unread) =
        row;
    let arguments = arguments
        .as_ref()
        .and_then(|StoredJson(read)| read.as_object());
    let graph = graph
        .as_ref()
        .map(|StoredJson(read)| workflow_graph(read))
        .unwrap_or_default();
    ScheduledWorkflow {
        id: id.to_string(),
        project_id,
        schedule: schedule_named(arguments, &graph),
        withholds_global_variables: withholds,
        saved_at,
        kept: KeptSchedule {
            schedule,
            next_run_at,
            unread,
        },
    }
}

/// At most `limit` of the workflows that a schedule starts, in the order of their ids, after the
/// id `after`; from the first one where that is none. Fewer are the last ones: one that cannot be
/// read is logged, and the next takes its place.
pub(crate) async fn page_after(
    pool: &PgPool,
    after: &str,
    limit: usize,
) -> Result<Vec<ScheduledWorkflow>, sqlx::Error> {
    let sql = format!(
        r#"{FIND_SQL} WHERE {IS_LIVE} AND workflow."_id" > $1 ORDER BY workflow."_id" LIMIT $2"#
    );
    let mut last = Uuid::parse_str(after).unwrap_or_default();
    let mut page = Vec::new();
    loop {
        let wanted = limit - page.len();
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(last)
            .bind(i64::try_from(wanted).unwrap_or(i64::MAX))
            .fetch_all(pool)
            .await?;
        for row in &rows {
            last = row.try_get(0)?;
            let read = one_of_many("scheduled workflow", Some(last), Row::from_row(row));
            page.extend(read.map(scheduled_workflow));
        }
        if rows.len() < wanted || page.len() == limit {
            return Ok(page);
        }
    }
}

/// The workflow `workflow_id`, if a schedule starts it.
pub(crate) async fn find(
    pool: &PgPool,
    workflow_id: &str,
) -> Result<Option<ScheduledWorkflow>, sqlx::Error> {
    let Ok(id) = Uuid::parse_str(workflow_id) else {
        return Ok(None);
    };
    let sql = format!(r#"{FIND_SQL} WHERE {IS_LIVE} AND workflow."_id" = $1"#);
    let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(scheduled_workflow))
}

/// Keeps `to` as the schedule that the workflow `workflow_id` runs by, unless it is no longer
/// `from`: somebody else has changed it since it was read.
pub(crate) async fn keep(
    pool: &PgPool,
    workflow_id: &str,
    from: &KeptSchedule,
    to: &KeptSchedule,
) -> Result<(), sqlx::Error> {
    let Ok(id) = Uuid::parse_str(workflow_id) else {
        return Ok(());
    };
    sqlx::query(
        r#"INSERT INTO "ou_workflow_schedules" AS kept
               ("workflow_id", "schedule", "next_run_at", "unread")
           VALUES ($1, $2, $3, $4)
           ON CONFLICT ("workflow_id") DO UPDATE SET "schedule" = EXCLUDED."schedule",
               "next_run_at" = EXCLUDED."next_run_at", "unread" = EXCLUDED."unread"
           WHERE kept."schedule" IS NOT DISTINCT FROM $5
             AND kept."next_run_at" IS NOT DISTINCT FROM $6"#,
    )
    .bind(id)
    .bind(&to.schedule)
    .bind(to.next_run_at)
    .bind(&to.unread)
    .bind(&from.schedule)
    .bind(from.next_run_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Forgets the schedules of the workflows that none starts any more - turned off, archived,
/// deleted, or moved to another trigger - of `only` these, or of all: turned on again, a workflow
/// does not run for the times that passed while it was off.
pub(crate) async fn forget_ended(pool: &PgPool, only: Option<&[Uuid]>) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"DELETE FROM "ou_workflow_schedules" AS kept
           WHERE ($1::uuid[] IS NULL OR kept."workflow_id" = ANY($1))
             AND NOT EXISTS (SELECT 1 FROM "Workflow" AS workflow
                 WHERE workflow."_id" = kept."workflow_id" AND {IS_LIVE})"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(only)
        .execute(pool)
        .await?;
    Ok(())
}

/// Whether the workflow has run since `since` without somebody starting it by hand.
pub(crate) async fn has_run_since(
    pool: &PgPool,
    workflow_id: &str,
    since: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let Ok(id) = Uuid::parse_str(workflow_id) else {
        return Ok(false);
    };
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "WorkflowLog" WHERE "workflowId" = $1
               AND "createdAt" >= $2 AND "startedByUserId" IS NULL
               AND "workflowStatus" <> 'Not Scheduled' AND "deletedAt" IS NULL)"#,
    )
    .bind(id)
    .bind(since)
    .fetch_one(pool)
    .await
}
