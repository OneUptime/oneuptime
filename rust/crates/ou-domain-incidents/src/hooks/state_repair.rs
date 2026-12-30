//! The incidents, alerts, episodes and maintenance events that do not agree with their timeline.
//!
//! One is in another state than the last line says (#17760). A state change, or the delete of a
//! line, that was cut in the middle left it so before its writes were one transaction, and a state
//! that an update wrote without its line still does. Such an incident is resolved by its timeline,
//! and goes on paging; so a job looks for them.
//!
//! Another has a line that does not end where the next one starts (#20582): the start of that one
//! was corrected, or a line between the two deleted, before the end went with it. The time it was
//! in each state is wrong then, and the job looks for these, too.
//!
//! And an incident, an alert or an episode may not say who acknowledged it (#21627), as none did
//! before the release that keeps it on the record. The job runs as a server starts, so they all
//! have it soon after the upgrade.
//!
//! A run goes round all records once, a page at a time, from where the last one stopped: where there
//! are more than it has time for, the next one reads the rest first (#22200).

use super::records::{put_acknowledgements_right, put_ends_right, TimelineSpec, TIMELINES};
use super::state_on_update::StateWrittenByUpdate;
use super::{millis_text, table};
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgRow, PgService};
use ou_runtime::job_failures::one_failed;
use ou_workers::cron::HandlerError;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::failed;
use ou_workers::rotation::{read_cursor, RotationRun};
use serde_json::{json, Value};
use sqlx::{postgres, AssertSqlSafe, FromRow, PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The job that puts the states of all kinds of records right.
pub(crate) const PUT_STATES_RIGHT_JOB: &str = "Incident:KeepCurrentStateConsistent";

/// While a record or its timeline was written this many minutes ago or less, the other may still
/// be on its way.
const UNDER_WAY_MINUTES: i32 = 2;

const RECORDS_AT_ONCE: i64 = 2000;

/// A record whose state is not that of the last line of its timeline.
#[derive(Debug)]
struct Apart {
    record_id: Uuid,
    project_id: Uuid,
    /// The state of the record.
    state_id: Uuid,
    line_id: Uuid,
    /// Who wrote the line.
    user_id: Option<Uuid>,
    /// Whether the record went on to its state, and only the line of that is missing. Otherwise the
    /// record has yet to follow its timeline.
    lacks_line: bool,
    /// Since when the record is in its state, as far as it says.
    since: DateTime<Utc>,
}

impl FromRow<'_, postgres::PgRow> for Apart {
    fn from_row(row: &postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            record_id: row.try_get("record_id")?,
            project_id: row.try_get("project_id")?,
            state_id: row.try_get("state_id")?,
            line_id: row.try_get("line_id")?,
            user_id: row.try_get("user_id")?,
            lacks_line: row.try_get("lacks_line")?,
            since: row.try_get("since")?,
        })
    }
}

/// What came of the records that a run found.
#[derive(Debug, Default)]
struct Repairs {
    put_right: u64,
    left: u64,
}

impl Repairs {
    /// Puts the records of a page right, each with its project, as far as there is time.
    async fn of_page(
        &mut self,
        service: &PgService,
        pool: &PgPool,
        (timeline, state): (TimelineSpec, StateWrittenByUpdate),
        page: &[(Uuid, Uuid)],
        deadline: &JobDeadline,
    ) -> Result<(), HandlerError> {
        let record_table = timeline.parent_table;
        let records: Vec<Uuid> = page.iter().map(|(record, _)| *record).collect();
        for apart in apart_among(pool, record_table, state, &records).await? {
            if deadline.has_passed() {
                break;
            }
            let record_id = apart.record_id;
            let came = put_one_right(service, state, apart).await;
            self.count(record_table, record_id, "its state", came);
        }
        for record_id in with_wrong_ends_among(pool, timeline, &records).await? {
            if deadline.has_passed() {
                break;
            }
            let came = put_ends_right(service, timeline, record_id).await;
            self.count(record_table, record_id, "when a state ended", came);
        }
        let written = put_acknowledgements_right(pool, timeline, page).await;
        let written = written.map_err(failed)?;
        if written > 0 {
            tracing::info!(
                table = record_table,
                records = written,
                "wrote on records who acknowledged them, as their timelines say"
            );
        }
        Ok(())
    }

    /// Counts and logs what came of a record whose timeline says something else in what `wrong`
    /// names.
    fn count(&mut self, table: &str, record_id: Uuid, wrong: &str, came: Result<(), DbError>) {
        match came {
            Ok(()) => {
                self.put_right += 1;
                tracing::warn!(
                    table,
                    %record_id,
                    wrong,
                    "a record and its timeline did not agree, and are put right"
                );
            }
            Err(error) => {
                self.left += 1;
                tracing::error!(
                    table,
                    %record_id,
                    wrong,
                    %error,
                    "a record and its timeline do not agree, and could not be put right"
                );
            }
        }
    }
}

/// Puts each of these records in the state its timeline says, or writes the line that is missing,
/// and has each line of its timeline end where the next one starts, with all that follows on it.
/// Answers how many it put right. One that fails, or a page of them, is logged, the rest go on, and
/// the run fails. Beside that, each record says from then on who acknowledged it.
///
/// It begins behind the last page that the run before began, and comes to the records up to there
/// at the end.
pub(crate) async fn put_states_right(
    service: &PgService,
    pool: &PgPool,
    cache: &dyn CacheBackend,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let mut repairs = Repairs::default();
    let mut read: BTreeMap<&str, usize> = BTreeMap::new();
    let mut pages = RotationRun::new(cache, PUT_STATES_RIGHT_JOB);
    let (first_kind, begun_after) = place_of_last_run(cache).await;
    // The kind it begins with has two turns: the last is for the records up to where it began.
    let turns = TIMELINES.iter().cycle().skip(first_kind);
    'round: for (turn, &kind) in turns.take(TIMELINES.len() + 1).enumerate() {
        let record_table = kind.0.parent_table;
        let (is_first, is_last) = (turn == 0, turn == TIMELINES.len());
        let mut after = if is_first { begun_after } else { Uuid::nil() };
        let up_to = if is_last { begun_after } else { Uuid::max() };
        loop {
            let page = next_records(pool, record_table, after, up_to).await?;
            let Some((last, _)) = page.last().copied() else {
                break;
            };
            if !pages.begin(&place(record_table, last), deadline).await {
                break 'round;
            }
            *read.entry(record_table).or_default() += page.len();
            let done = repairs.of_page(service, pool, kind, &page, deadline).await;
            if let Err(error) = done {
                tracing::error!(
                    table = record_table,
                    %after,
                    %error,
                    "a page of records could not be put right"
                );
                one_failed("pages of records", &error);
            }
            after = last;
        }
    }
    if pages.stopped_at_deadline {
        tracing::warn!(
            ?read,
            "{PUT_STATES_RIGHT_JOB}: stopped before it had read all records; its next run goes on from there"
        );
    }
    let Repairs { put_right, left } = repairs;
    if left > 0 {
        return Err(HandlerError::Failed(format!(
            "{left} record(s) do not agree with their timeline; {put_right} were put right."
        )));
    }
    Ok(put_right)
}

/// Where a run is, as it is kept for the next one: behind the record `after` of a table.
fn place(record_table: &str, after: Uuid) -> String {
    format!("{record_table}/{after}")
}

/// Where the last run was: the kind of its records, as [`TIMELINES`] counts them, and behind which
/// of them. Before the first of all, when nothing is kept.
async fn place_of_last_run(cache: &dyn CacheBackend) -> (usize, Uuid) {
    let kept = read_cursor(cache, PUT_STATES_RIGHT_JOB).await;
    let read_place = |kept: String| {
        let (record_table, after) = kept.split_once('/')?;
        let is_of_it = |(timeline, _): &(TimelineSpec, _)| timeline.parent_table == record_table;
        Some((TIMELINES.iter().position(is_of_it)?, after.parse().ok()?))
    };
    kept.and_then(read_place).unwrap_or_default()
}

/// The next records of a table behind `after`, up to `up_to`, each with its project.
async fn next_records(
    pool: &PgPool,
    record_table: &str,
    after: Uuid,
    up_to: Uuid,
) -> Result<Vec<(Uuid, Uuid)>, HandlerError> {
    sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT "_id", "projectId" FROM "{record_table}"
           WHERE "deletedAt" IS NULL AND "_id" > $1 AND "_id" <= $2
           ORDER BY "_id"
           LIMIT $3"#
    )))
    .bind(after)
    .bind(up_to)
    .bind(RECORDS_AT_ONCE)
    .fetch_all(pool)
    .await
    .map_err(failed)
}

/// That nobody has written at the timeline of `record` for `$2` minutes: what follows on a write
/// may still be on its way.
fn is_quiet(timeline_table: &str, record_column: &str, record: &str) -> String {
    format!(
        r#"NOT EXISTS (
               SELECT 1 FROM "{timeline_table}" q
               WHERE q."{record_column}" = {record}
                 AND GREATEST(q."createdAt", q."deletedAt") >= NOW() - make_interval(mins => $2))"#
    )
}

/// The records whose timeline has a line that does not end where the next one starts. One whose
/// last line has ended is left alone: a start that was corrected to a time past the later ones made
/// it the last, and nobody but the person who did knows when it was.
///
/// Up to March 2025 an end was written some milliseconds beside the next start. That is no gap
/// anyone sees.
///
/// Whether somebody is writing at a timeline is asked last, of those few: asked of every record,
/// PostgreSQL may read the whole timeline table to answer it, for each page.
async fn with_wrong_ends_among(
    pool: &PgPool,
    timeline: TimelineSpec,
    records: &[Uuid],
) -> Result<Vec<Uuid>, HandlerError> {
    let TimelineSpec {
        timeline_table,
        record_column,
        ..
    } = timeline;
    let is_quiet = is_quiet(timeline_table, record_column, "wrong.record_id");
    sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT wrong.record_id
           FROM (SELECT l.record_id
                 FROM (SELECT t."{record_column}" AS record_id, t."endsAt",
                              LEAD(t."_id") OVER of_record AS next_id,
                              LEAD(t."startsAt") OVER of_record AS next_starts_at
                       FROM "{timeline_table}" t
                       WHERE t."{record_column}" = ANY($1) AND t."deletedAt" IS NULL
                       WINDOW of_record AS (PARTITION BY t."{record_column}"
                                            ORDER BY t."startsAt" NULLS FIRST, t."createdAt")) l
                 GROUP BY l.record_id
                 HAVING bool_or(l.next_id IS NULL AND l."endsAt" IS NULL)
                    AND bool_or(l.next_starts_at IS NOT NULL
                                AND (l."endsAt" BETWEEN l.next_starts_at - INTERVAL '1 second'
                                                    AND l.next_starts_at + INTERVAL '1 second')
                                    IS NOT TRUE)) wrong
           WHERE {is_quiet}
           ORDER BY wrong.record_id"#
    )))
    .bind(records)
    .bind(UNDER_WAY_MINUTES)
    .fetch_all(pool)
    .await
    .map_err(failed)
}

async fn apart_among(
    pool: &PgPool,
    record_table: &str,
    state: StateWrittenByUpdate,
    records: &[Uuid],
) -> Result<Vec<Apart>, HandlerError> {
    let StateWrittenByUpdate {
        state_keys: [current, _],
        state_table,
        timeline_table,
        record_column,
        timeline_state_column,
        ..
    } = state;
    let is_quiet = is_quiet(timeline_table, record_column, r#"r."_id""#);
    // States only move down the project's list: a record further along than its timeline went on
    // without a line, unless the line was there and is deleted.
    sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT r."_id" AS record_id, r."projectId" AS project_id, r."{current}" AS state_id,
                  l."_id" AS line_id, l."createdByUserId" AS user_id,
                  (COALESCE(rs."order" > ls."order", FALSE)
                   AND NOT EXISTS (SELECT 1 FROM "{timeline_table}" t
                                   WHERE t."{record_column}" = r."_id"
                                     AND t."{timeline_state_column}" = r."{current}")) AS lacks_line,
                  GREATEST(r."updatedAt", l."startsAt") AS since
           FROM "{record_table}" r
           CROSS JOIN LATERAL (
               SELECT t.* FROM "{timeline_table}" t
               WHERE t."{record_column}" = r."_id" AND t."deletedAt" IS NULL
               ORDER BY t."startsAt" DESC NULLS LAST, t."createdAt" DESC
               LIMIT 1) l
           LEFT JOIN "{state_table}" rs ON rs."_id" = r."{current}"
           LEFT JOIN "{state_table}" ls ON ls."_id" = l."{timeline_state_column}"
           WHERE r."_id" = ANY($1)
             AND r."{current}" <> l."{timeline_state_column}"
             AND l."endsAt" IS NULL
             AND r."updatedAt" < NOW() - make_interval(mins => $2)
             AND {is_quiet}"#
    )))
    .bind(records)
    .bind(UNDER_WAY_MINUTES)
    .fetch_all(pool)
    .await
    .map_err(failed)
}

async fn put_one_right(
    service: &PgService,
    state: StateWrittenByUpdate,
    apart: Apart,
) -> Result<(), DbError> {
    let timeline = table(state.timeline_table)?;
    if apart.lacks_line {
        let (project, record) = (apart.project_id.to_string(), apart.record_id.to_string());
        let mut line = state.line_of_update(&project, &record, &apart.state_id.to_string());
        line.insert("startsAt".to_string(), json!(millis_text(&apart.since)));
        let root = InteractionProps::root();
        return service
            .create(timeline, line, &root, Vec::new())
            .await
            .map(|_| ());
    }
    let mut by = InteractionProps::root();
    by.user_id = apart.user_id.map(|user_id| user_id.to_string());
    let line = CreateBy::new(PgRow::new(), by);
    service
        .go_on_with_create(timeline, apart.line_id, line, Value::Null)
        .await
        .map(|_| ())
}
