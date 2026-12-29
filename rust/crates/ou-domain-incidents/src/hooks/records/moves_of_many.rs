//! Moves many incidents, or many alerts, of a project together: those an episode takes along, and
//! those linked to an incident (Node's `IncidentStatesChange` and `AlertStatesChange`).
//!
//! One transaction writes their lines, moves them, ends the on-call runs and the pages that their
//! new state ends, and has the job of the change that takes them along go on with what their lines
//! set off ([`StateSteps`]). So a feed or a chat that takes its time keeps no one paged, and what
//! follows a move is done even when the server stops next.

use super::*;
use crate::hooks::moved_by::MovedBy;
use crate::hooks::state_steps::LineAlong;
use crate::record_on_call::{end_paging_of_many, MovedInto};
use chrono::{SubsecRound, TimeDelta};
use ou_db_pg::data_check_health::refresh_checks_of_alerts;
use ou_db_pg::RecordChange as RowChange;
use sqlx::PgConnection;
use std::collections::{BTreeMap, HashMap};

/// How many records move in one transaction.
const MOVED_AT_ONCE: usize = 500;

/// How long the records are waited for that somebody else is changing, once the others moved.
const WAIT_FOR_HELD: &str = "SET LOCAL lock_timeout = '1s'";

/// What PostgreSQL calls a wait that was too long.
const LOCK_NOT_AVAILABLE: &str = "55P03";

/// A record that is to move along with another.
#[derive(Debug, Clone)]
pub(in crate::hooks) struct ToMove {
    pub(in crate::hooks) record_id: Uuid,
    /// The state it was in when it was read.
    pub(in crate::hooks) from: Uuid,
    pub(in crate::hooks) to: Uuid,
    /// Why, as its timeline says it.
    pub(in crate::hooks) cause: String,
    /// The incident it is linked to and follows.
    pub(in crate::hooks) with_incident: Option<Uuid>,
}

/// A record that moved along with another, for whoever listens to changes.
#[derive(Debug, Clone)]
pub(in crate::hooks) struct Moved {
    record: Record,
    record_id: Uuid,
    from: Uuid,
    to: Uuid,
    line_id: Uuid,
    /// The line before, which ends as this one starts.
    line_before: Uuid,
    at: DateTime<Utc>,
}

/// What became of records that were to move.
#[derive(Debug, Default)]
pub(in crate::hooks) struct Outcome {
    pub(in crate::hooks) moved: Vec<Moved>,
    /// Those that are not as they were read, that somebody else goes on changing, or whose timeline
    /// says something else than they do: each is to move by itself ([`move_alone`]).
    pub(in crate::hooks) alone: Vec<ToMove>,
    /// Those that could not move now.
    pub(in crate::hooks) left: Vec<ToMove>,
}

/// What one transaction did.
#[derive(Debug, Default)]
struct Written {
    moved: Vec<Moved>,
    alone: Vec<ToMove>,
    /// Those that somebody else is changing, which kept no other from moving.
    held: Vec<ToMove>,
}

/// The records of one kind in a project, the states they can be in, and who moved what they move
/// along with.
#[derive(Debug, Clone, Copy)]
pub(in crate::hooks) struct MovingRecords<'a> {
    pub(in crate::hooks) pool: &'a PgPool,
    pub(in crate::hooks) record: Record,
    pub(in crate::hooks) project_id: Uuid,
    pub(in crate::hooks) states: &'a [StateDefinition],
    pub(in crate::hooks) by: &'a MovedBy,
}

/// A record as it stands: its state, and the last line of its timeline, with its state, when it
/// starts, and whether it ends.
type Standing = (
    Uuid,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<DateTime<Utc>>,
    bool,
);

impl MovingRecords<'_> {
    /// Moves `records`, whose owners are not told of it, and has the job of `steps` go on with
    /// their lines. A record keeps no other from moving.
    pub(in crate::hooks) async fn move_together(
        self,
        mut records: Vec<ToMove>,
        steps: &mut StateSteps,
    ) -> Outcome {
        let mut outcome = Outcome::default();
        // In the order of their ids: so no two that move the same records wait for each other.
        records.sort_by_key(|one| one.record_id);
        records.dedup_by_key(|one| one.record_id);
        while !records.is_empty() {
            let rest = records.split_off(records.len().min(MOVED_AT_ONCE));
            let some = std::mem::replace(&mut records, rest);
            let timeline = self.record.names().timeline_table;
            let mut locks = Vec::with_capacity(some.len());
            for one in &some {
                locks.push(TimelineStateLock::acquire(timeline, &one.record_id.to_string()).await);
            }
            let is_answered = self.move_some(some, steps, &mut outcome).await;
            futures::future::join_all(locks.into_iter().map(TimelineStateLock::release)).await;
            if !is_answered {
                outcome.left.append(&mut records);
            }
        }
        outcome
    }

    /// Moves `records`, whose locks are held, in one transaction, and in another those that somebody
    /// else was changing then. Where the database refuses what that writes, each half goes in one of
    /// its own, until the record that it refuses is alone. Whether the database answered.
    async fn move_some(
        self,
        records: Vec<ToMove>,
        steps: &mut StateSteps,
        outcome: &mut Outcome,
    ) -> bool {
        let mut parts = vec![(records, false)];
        while let Some((mut part, waits)) = parts.pop() {
            let error = match self.try_to_move(&part, waits, steps).await {
                Ok(written) => {
                    outcome.moved.extend(written.moved);
                    outcome.alone.extend(written.alone);
                    if !written.held.is_empty() {
                        parts.push((written.held, true));
                    }
                    continue;
                }
                Err(error) => error,
            };
            let code = error.as_database_error().and_then(|error| error.code());
            let code = code.as_deref().unwrap_or_default();
            if waits && code == LOCK_NOT_AVAILABLE {
                outcome.alone.append(&mut part);
                continue;
            }
            let is_refused = is_refusal_of_what_was_written(code);
            if is_refused && part.len() > 1 {
                parts.push((part.split_off(part.len() / 2), waits));
                parts.push((part, waits));
                continue;
            }
            tracing::error!(
                project_id = %self.project_id,
                records = part.len(),
                first = part.first().map(|one| tracing::field::display(one.record_id)),
                %error,
                "Records of {} could not move along with another",
                self.record.names().table
            );
            outcome.left.append(&mut part);
            if !is_refused {
                outcome
                    .left
                    .extend(parts.into_iter().flat_map(|(part, _)| part));
                return false;
            }
        }
        true
    }

    async fn try_to_move(
        self,
        records: &[ToMove],
        waits: bool,
        steps: &mut StateSteps,
    ) -> Result<Written, sqlx::Error> {
        let along_before = steps.along().len();
        let mut transaction = self.pool.begin().await?;
        let written = self
            .write_moves(&mut transaction, records, waits, steps)
            .await;
        let written = match written {
            Ok(written) => written,
            Err(error) => {
                steps.keep_first_along(along_before);
                return Err(error);
            }
        };
        if let Err(error) = transaction.commit().await {
            // Without the database's own word they may have moved all the same. Then their lines
            // are there, and are gone on with.
            if error.as_database_error().is_some() {
                steps.keep_first_along(along_before);
            }
            return Err(error);
        }
        Ok(written)
    }

    async fn write_moves(
        self,
        conn: &mut PgConnection,
        records: &[ToMove],
        waits: bool,
        steps: &mut StateSteps,
    ) -> Result<Written, sqlx::Error> {
        let ids: Vec<Uuid> = records.iter().map(|one| one.record_id).collect();
        let held = self.hold(conn, &ids, waits).await?;
        let standing = self.read(conn, &ids).await?;
        // To the millisecond, as every time of a timeline.
        let now = Utc::now().trunc_subsecs(3);
        let mut written = Written::default();
        let mut causes: Vec<&str> = Vec::new();
        let mut lines: Vec<LineAlong> = Vec::new();
        for one in records {
            // One that is not there any more moves nowhere.
            let Some(&(_, state_id, line, line_state_id, starts_at, is_ended)) =
                standing.get(&one.record_id)
            else {
                continue;
            };
            if !held.contains(&one.record_id) {
                written.held.push(one.clone());
                continue;
            }
            let is_as_read = [state_id, line_state_id] == [Some(one.from); 2] && !is_ended;
            let last = line.zip(starts_at).filter(|_| is_as_read);
            let Some((line_before, starts_at)) = last else {
                written.alone.push(one.clone());
                continue;
            };
            let line_id = Uuid::now_v7();
            causes.push(&one.cause);
            lines.push(LineAlong {
                timeline: self.record.names().timeline_table.to_string(),
                line_id,
                record_id: one.record_id,
                state_id: one.to,
                with_incident: one.with_incident,
                is_told: false,
            });
            written.moved.push(Moved {
                record: self.record,
                record_id: one.record_id,
                from: one.from,
                to: one.to,
                line_id,
                line_before,
                // One whose last line begins later than now moves right after that.
                at: now.max(starts_at + TimeDelta::milliseconds(1)),
            });
        }
        if written.moved.is_empty() {
            return Ok(written);
        }
        self.write_lines(conn, &written.moved, &causes, now).await?;
        self.write_states(conn, &written.moved).await?;
        let moved: Vec<Uuid> = written.moved.iter().map(|one| one.record_id).collect();
        let timeline = self.record.names().timeline();
        write_acknowledgements(conn, timeline, self.states, &moved).await?;
        let mut into: BTreeMap<Uuid, Vec<(Uuid, Uuid)>> = BTreeMap::new();
        for one in &written.moved {
            into.entry(one.to)
                .or_default()
                .push((one.record_id, one.from));
        }
        for (state_id, records) in &into {
            let moved = MovedInto {
                kind: self.record.triggered_kind(),
                project_id: self.project_id,
                state_id: *state_id,
                records,
                states: self.states,
            };
            end_paging_of_many(conn, moved, now).await?;
        }
        steps.take_along_on(conn, lines).await?;
        Ok(written)
    }

    /// Holds the records `ids` until the transaction of `conn` is over: those that it holds. One
    /// that somebody else holds is left out, unless it `waits` for them.
    async fn hold(
        self,
        conn: &mut PgConnection,
        ids: &[Uuid],
        waits: bool,
    ) -> Result<HashSet<Uuid>, sqlx::Error> {
        let how = if waits {
            sqlx::query(WAIT_FOR_HELD).execute(&mut *conn).await?;
            r#"ORDER BY "_id" FOR NO KEY UPDATE"#
        } else {
            "FOR NO KEY UPDATE SKIP LOCKED"
        };
        let held: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{table}"
               WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
               {how}"#,
            table = self.record.names().table
        )))
        .bind(ids)
        .bind(self.project_id)
        .fetch_all(conn)
        .await?;
        Ok(held.into_iter().collect())
    }

    /// The records `ids` as they stand, once they are held: with what was written until then.
    async fn read(
        self,
        conn: &mut PgConnection,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Standing>, sqlx::Error> {
        let names = self.record.names();
        let [state_column, _] = names.state_keys;
        let [line_state_column, _] = names.timeline_state_keys;
        let standing: Vec<Standing> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT record."_id", record."{state_column}", latest."_id",
                      latest."{line_state_column}", latest."startsAt", latest."endsAt" IS NOT NULL
               FROM "{table}" record
               LEFT JOIN LATERAL (
                   SELECT line."_id", line."{line_state_column}", line."startsAt", line."endsAt"
                   FROM "{timeline}" line
                   WHERE line."{record_column}" = record."_id" AND line."deletedAt" IS NULL
                   ORDER BY line."startsAt" DESC NULLS LAST, line."createdAt" DESC
                   LIMIT 1
               ) latest ON TRUE
               WHERE record."_id" = ANY($1) AND record."projectId" = $2
                 AND record."deletedAt" IS NULL"#,
            table = names.table,
            timeline = names.timeline_table,
            record_column = names.record_column
        )))
        .bind(ids)
        .bind(self.project_id)
        .fetch_all(conn)
        .await?;
        Ok(standing.into_iter().map(|one| (one.0, one)).collect())
    }

    /// Writes a line for each of `moved`, as a create of it by OneUptime does that names who moved
    /// what they move along with, and ends the lines before.
    async fn write_lines(
        self,
        conn: &mut PgConnection,
        moved: &[Moved],
        causes: &[&str],
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let names = self.record.names();
        let timeline = names.timeline_table;
        let [line_state_column, _] = names.timeline_state_keys;
        // The status page subscribers of an incident hear of the episode.
        let (subscriber_columns, subscribers) = match self.record {
            Record::Incident => (
                r#", "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus",
                     "subscriberNotificationStatusMessage""#,
                ", FALSE, 'Skipped', $11",
            ),
            Record::Alert => ("", ""),
        };
        let line_ids: Vec<Uuid> = moved.iter().map(|one| one.line_id).collect();
        let record_ids: Vec<Uuid> = moved.iter().map(|one| one.record_id).collect();
        let state_ids: Vec<Uuid> = moved.iter().map(|one| one.to).collect();
        let starts: Vec<DateTime<Utc>> = moved.iter().map(|one| one.at).collect();
        let insert = format!(
            r#"INSERT INTO "{timeline}" ("_id", "projectId", "{record_column}",
                   "{line_state_column}", "rootCause", "startsAt", "isOwnerNotified",
                   "createdAt", "updatedAt", "version", "createdByUserId", "createdByActorType",
                   "createdByActorId"{subscriber_columns})
               SELECT moved.line_id, $1, moved.record_id, moved.state_id, moved.cause,
                      moved.starts_at, TRUE, $7, $7, 1, $8, $9, $10{subscribers}
               FROM UNNEST($2::uuid[], $3::uuid[], $4::uuid[], $5::text[], $6::timestamptz[])
                   AS moved (line_id, record_id, state_id, cause, starts_at)"#,
            record_column = names.record_column
        );
        let insert = sqlx::query(sqlx::AssertSqlSafe(insert))
            .bind(self.project_id)
            .bind(&line_ids)
            .bind(&record_ids)
            .bind(&state_ids)
            .bind(causes)
            .bind(&starts)
            .bind(now)
            .bind(self.by.user_id)
            .bind(self.by.actor_type())
            .bind(self.by.actor_id);
        let insert = match self.record {
            Record::Incident => insert.bind(SUBSCRIBERS_SKIPPED_ON_STATE_CHANGE_MESSAGE),
            Record::Alert => insert,
        };
        insert.execute(&mut *conn).await?;

        let lines_before: Vec<Uuid> = moved.iter().map(|one| one.line_before).collect();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{timeline}" AS line
               SET "endsAt" = moved.starts_at, "version" = line."version" + 1,
                   "updatedAt" = NOW()
               FROM UNNEST($1::uuid[], $2::timestamptz[]) AS moved (line_id, starts_at)
               WHERE line."_id" = moved.line_id"#
        )))
        .bind(&lines_before)
        .bind(&starts)
        .execute(conn)
        .await
        .map(|_| ())
    }

    /// Writes the state of each of `moved` on the record itself.
    async fn write_states(
        self,
        conn: &mut PgConnection,
        moved: &[Moved],
    ) -> Result<(), sqlx::Error> {
        let names = self.record.names();
        let [state_column, _] = names.state_keys;
        let record_ids: Vec<Uuid> = moved.iter().map(|one| one.record_id).collect();
        let state_ids: Vec<Uuid> = moved.iter().map(|one| one.to).collect();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" AS record
               SET "{state_column}" = moved.state_id, "version" = record."version" + 1,
                   "updatedAt" = NOW()
               FROM UNNEST($1::uuid[], $2::uuid[]) AS moved (record_id, state_id)
               WHERE record."_id" = moved.record_id"#,
            table = names.table
        )))
        .bind(&record_ids)
        .bind(&state_ids)
        .execute(conn)
        .await
        .map(|_| ())
    }
}

/// Whether the `code` of an error says that the database refused what was written, or gave way to
/// somebody else: other records may move then. Else it did not answer, or writes nothing at all.
fn is_refusal_of_what_was_written(code: &str) -> bool {
    let classes = ["22", "23", "40", "P0"];
    classes.iter().any(|class| code.starts_with(class))
}

/// Moves `one`, a record of `project_id` that could not move with the others, as a change of its own
/// that OneUptime makes, for whoever moved what it moves along with. Nothing where it is in that
/// state by now, or gone.
pub(in crate::hooks) async fn move_alone(
    ctx: HookContext<'_>,
    pool: &PgPool,
    (record, project_id): (Record, Uuid),
    one: &ToMove,
    by: &MovedBy,
) -> Result<(), DbError> {
    let names = record.names();
    let [state_column, _] = names.state_keys;
    let last_line_at: Option<Option<DateTime<Utc>>> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT (SELECT MAX(line."startsAt") FROM "{timeline}" line
                       WHERE line."{record_column}" = record."_id" AND line."deletedAt" IS NULL)
               FROM "{table}" record
               WHERE record."_id" = $1 AND record."{state_column}" <> $2
                 AND record."deletedAt" IS NULL"#,
            timeline = names.timeline_table,
            record_column = names.record_column,
            table = names.table
        )))
        .bind(one.record_id)
        .bind(one.to)
        .fetch_optional(pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
    let Some(last_line_at) = last_line_at else {
        return Ok(());
    };
    let [line_state_column, _] = names.timeline_state_keys;
    let mut line = object([
        ("projectId", json!(project_id)),
        (names.record_column, json!(one.record_id)),
        (line_state_column, json!(one.to)),
        ("rootCause", json!(one.cause)),
        ("isOwnerNotified", json!(true)),
    ]);
    if let Some(last) = last_line_at.filter(|at| *at > Utc::now()) {
        let after = last + TimeDelta::milliseconds(1);
        line.insert("startsAt".to_string(), json!(after.to_rfc3339()));
    }
    if record == Record::Incident {
        line.extend(object([
            ("shouldStatusPageSubscribersBeNotified", json!(false)),
            ("subscriberNotificationStatus", json!("Skipped")),
        ]));
    }
    let timeline = table(names.timeline_table)?;
    ctx.service
        .create_with(timeline, by.line_along(line))
        .await?;
    Ok(())
}

/// Tells whoever listens to changes of records and their timelines, as the audit log, the workflows
/// and the open pages do, what moving `moved` changed: the state of each, and the end of the line
/// before. Whoever goes on with a line tells the last two of the line itself. The data checks that
/// such an alert is of follow it.
pub(in crate::hooks) async fn announce_moves(
    ctx: HookContext<'_>,
    project_id: Uuid,
    moved: &[Moved],
) {
    let root = InteractionProps::root();
    for record in [Record::Incident, Record::Alert] {
        let names = record.names();
        let [state_column, _] = names.state_keys;
        let moved: Vec<&Moved> = moved.iter().filter(|one| one.record == record).collect();
        let tables = find_table(names.table).zip(find_table(names.timeline_table));
        let Some((table, timeline)) = tables.filter(|_| !moved.is_empty()) else {
            continue;
        };
        let records: Vec<Uuid> = moved.iter().map(|one| one.record_id).collect();
        let ended: Vec<Uuid> = moved.iter().map(|one| one.line_before).collect();
        let service = ctx.service;
        service
            .announce_update(names.table, &records, &[state_column])
            .await;
        service
            .announce_update(names.timeline_table, &ended, &["endsAt"])
            .await;
        if let (Record::Alert, Some(pool)) = (record, service.primary_pool()) {
            refresh_checks_of_alerts(pool, &records).await;
        }
        for one in moved {
            let state = |id: Uuid| object([(state_column, json!(id))]);
            let end = |at: Value| object([("endsAt", at)]);
            for (table, id, before, after) in [
                (table, one.record_id, state(one.from), state(one.to)),
                (
                    timeline,
                    one.line_before,
                    end(Value::Null),
                    end(json!(millis_text(&one.at))),
                ),
            ] {
                let change = RowChange::new(id, Some(project_id), Some(before), after);
                service
                    .record_update_in_audit_log(table, change, &root)
                    .await;
            }
            service
                .record_create_in_audit_log(timeline, one.line_id, Some(project_id), &root)
                .await;
        }
    }
}
