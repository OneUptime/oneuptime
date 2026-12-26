//! The incidents, alerts, episodes and maintenance events that are in another state than the last
//! line of their timeline says (#17760). A state change that was cut in the middle left them so
//! before its writes were one transaction, and a line whose delete is cut, or a state that an
//! update wrote without its line, still does. Such an incident is resolved by its timeline, and goes
//! on paging; so a job looks for them.

use super::state_on_update::{
    StateWrittenByUpdate, ALERT_EPISODE_STATE, ALERT_STATE, INCIDENT_EPISODE_STATE, INCIDENT_STATE,
    SCHEDULED_MAINTENANCE_STATE,
};
use super::{millis_text, table};
use chrono::{DateTime, Utc};
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgRow, PgService};
use ou_workers::cron::HandlerError;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::failed;
use serde_json::{json, Value};
use sqlx::{postgres, AssertSqlSafe, FromRow, PgPool, Row};
use uuid::Uuid;

/// The kinds of records with a state, each by its table.
const RECORDS: [(&str, StateWrittenByUpdate); 5] = [
    ("Incident", INCIDENT_STATE),
    ("Alert", ALERT_STATE),
    ("IncidentEpisode", INCIDENT_EPISODE_STATE),
    ("AlertEpisode", ALERT_EPISODE_STATE),
    ("ScheduledMaintenance", SCHEDULED_MAINTENANCE_STATE),
];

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

/// Puts each of these records in the state its timeline says, or writes the line that is missing,
/// with all that follows on it, and answers how many. One that fails is logged, the rest go on, and
/// the run fails.
pub(crate) async fn put_states_right(
    service: &PgService,
    pool: &PgPool,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let (mut put_right, mut left) = (0, 0);
    for (record_table, state) in RECORDS {
        let mut after = None;
        while !deadline.has_passed() {
            let records = next_records(pool, record_table, after).await?;
            let Some(last) = records.last().copied() else {
                break;
            };
            after = Some(last);
            for apart in apart_among(pool, record_table, state, &records).await? {
                let record_id = apart.record_id;
                match put_one_right(service, state, apart).await {
                    Ok(()) => {
                        put_right += 1;
                        tracing::warn!(
                            table = record_table,
                            %record_id,
                            "a record was in another state than its timeline said, and is put right"
                        );
                    }
                    Err(error) => {
                        left += 1;
                        tracing::error!(
                            table = record_table,
                            %record_id,
                            %error,
                            "a record is in another state than its timeline says, and could not be put right"
                        );
                    }
                }
            }
        }
    }
    if left > 0 {
        return Err(HandlerError::Failed(format!(
            "{left} record(s) are in another state than their timeline says; {put_right} were put right."
        )));
    }
    Ok(put_right)
}

async fn next_records(
    pool: &PgPool,
    record_table: &str,
    after: Option<Uuid>,
) -> Result<Vec<Uuid>, HandlerError> {
    sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{record_table}"
           WHERE "deletedAt" IS NULL AND ($1::uuid IS NULL OR "_id" > $1)
           ORDER BY "_id"
           LIMIT $2"#
    )))
    .bind(after)
    .bind(RECORDS_AT_ONCE)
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
             AND NOT EXISTS (
                 SELECT 1 FROM "{timeline_table}" t
                 WHERE t."{record_column}" = r."_id"
                   AND GREATEST(t."createdAt", t."deletedAt")
                       >= NOW() - make_interval(mins => $2))"#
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
