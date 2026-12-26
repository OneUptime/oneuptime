//! What ends when a record is acknowledged or resolved: the on-call runs about it, and the pages of
//! the people those runs paged.
//!
//! Records that move together have all of theirs ended in the transaction that moves them
//! ([`end_paging_of_many`]): nobody is paged any more about a record that moved, however long it
//! takes to tell of the others.

use super::{RecordOnCallSpec, RecordStateChange};
use crate::escalation::TriggeredRecordKind;
use crate::paging_feed::run_text::{
    run_ended_while_waiting_message, run_record_handled_message, run_record_resolved_message,
    RUN_COMPLETED,
};
use crate::paging_feed::runs::tell_run_ended;
use crate::paging_feed::PagingFeedDeps;
use crate::pg::pg_err;
use crate::policy_runs::acknowledgement_clocks::{start_clocks_of_records, stop_clocks_of_records};
use crate::policy_runs::page_endings::{page_ended_message, ENDS_ONLY_BY_ANSWER_SQL};
use crate::state::{is_acknowledged_among, is_resolved_among, DomainError, StateDefinition};
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

/// Records of one kind and project that a state ends the paging about.
#[derive(Debug, Clone, Copy)]
pub(super) struct Reached<'a> {
    pub(super) spec: RecordOnCallSpec,
    pub(super) project_id: Uuid,
    pub(super) record_ids: &'a [Uuid],
    /// The state resolves them; else it acknowledges them.
    pub(super) is_resolved: bool,
}

impl Reached<'_> {
    /// Ends the runs about the records that their new state ends, and answers them, each with
    /// whether it only waited: resolved it ends all of them, acknowledged those that do not go on
    /// until they are answered (`ExecutePendingExecutions`). A run that waited never paged. One
    /// that OneUptime AI holds is ended by whatever reviews the holds.
    pub(super) async fn end_runs(
        self,
        executor: impl PgExecutor<'_>,
    ) -> Result<Vec<(Uuid, bool)>, sqlx::Error> {
        let noun = self.spec.pending_kind.noun();
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "OnCallDutyPolicyExecutionLog" AS run
               SET "status" = $7,
                   "statusMessage" = CASE
                       WHEN run."status" = 'Waiting' THEN $3
                       WHEN {ENDS_ONLY_BY_ANSWER_SQL} THEN $4
                       ELSE $5
                   END,
                   "updatedAt" = NOW()
               WHERE run."projectId" = $1
                 AND run."{col}" = ANY($2)
                 AND run."status" IN ('Waiting', 'Scheduled', 'Started', 'Executing')
                 AND ($6 OR NOT {ENDS_ONLY_BY_ANSWER_SQL})
                 AND COALESCE(run."userNotificationEventType", '') <> 'Test Page'
                 AND COALESCE(run."aiHoldOutcome", '') <> 'Holding'
                 AND run."deletedAt" IS NULL
               RETURNING run."_id", run."statusMessage" = $3"#,
            col = self.spec.triggered_by_col
        )))
        .bind(self.project_id)
        .bind(self.record_ids)
        .bind(run_ended_while_waiting_message(noun))
        .bind(run_record_resolved_message(noun))
        .bind(run_record_handled_message(noun))
        .bind(self.is_resolved)
        .bind(RUN_COMPLETED)
        .fetch_all(executor)
        .await
    }

    /// Ends the open pages of the people those runs paged: nobody is notified any more. Only the
    /// pages of whoever acknowledged the records are answered by it, those too whose notifications
    /// have all gone out; the others say why they are over
    /// (`UserOnCallLog:ExecutePendingExecutions`).
    pub(super) async fn end_pages(
        self,
        executor: impl PgExecutor<'_>,
        changed_by_user_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let handled = if self.is_resolved {
            "resolved"
        } else {
            "acknowledged"
        };
        let why = format!("{} is {handled}", self.spec.pending_kind.noun());
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "UserOnCallLog" AS page
               SET "status" = 'Completed',
                   "statusMessage" = CASE WHEN page."status" = 'Completed'
                       THEN page."statusMessage" ELSE $3 END,
                   "acknowledgedAt" = CASE WHEN page."userId" = $4
                       THEN COALESCE(page."acknowledgedAt", $5) ELSE page."acknowledgedAt" END,
                   "acknowledgedByUserId" = CASE WHEN page."userId" = $4
                       THEN COALESCE(page."acknowledgedByUserId", $4)
                       ELSE page."acknowledgedByUserId" END,
                   "updatedAt" = NOW()
               WHERE page."projectId" = $1
                 AND page."{col}" = ANY($2)
                 AND (page."status" IN ('Scheduled', 'Started', 'Executing', 'Already Paged')
                     OR (page."status" = 'Completed' AND page."acknowledgedAt" IS NULL
                         AND page."userId" = $4))
                 AND page."deletedAt" IS NULL
                 AND ($6 OR NOT EXISTS (
                     SELECT 1 FROM "OnCallDutyPolicyExecutionLog" AS run
                     WHERE run."_id" = page."onCallDutyPolicyExecutionLogId"
                       AND {ENDS_ONLY_BY_ANSWER_SQL}
                 ))"#,
            col = self.spec.triggered_by_col
        )))
        .bind(self.project_id)
        .bind(self.record_ids)
        .bind(page_ended_message(&why))
        .bind(changed_by_user_id.filter(|_| !self.is_resolved))
        .bind(now)
        .bind(self.is_resolved)
        .execute(executor)
        .await
        .map(|_| ())
    }
}

/// Records that OneUptime moved into one state together.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MovedInto<'a> {
    /// What they are.
    pub(crate) kind: TriggeredRecordKind,
    pub(crate) project_id: Uuid,
    pub(crate) state_id: Uuid,
    /// Each, with the state it was in before.
    pub(crate) records: &'a [(Uuid, Uuid)],
    /// The states of their project.
    pub(crate) states: &'a [StateDefinition],
}

/// Has the paging about records that moved together follow them, as
/// [`on_record_state_changed`](super::on_record_state_changed) does it for one, on the connection
/// that moves them: the clocks of policies that page again start or stop, and the runs and the
/// pages end. Whoever goes on with the line of each tells how its runs ended
/// ([`tell_runs_ended_before`]).
pub(crate) async fn end_paging_of_many(
    conn: &mut PgConnection,
    moved: MovedInto<'_>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let Some(spec) = RecordOnCallSpec::for_kind(moved.kind) else {
        return Ok(());
    };
    let (project_id, states) = (moved.project_id, moved.states);
    let state_id = moved.state_id.to_string();
    let is_resolved = is_resolved_among(states, &state_id);
    let is_acknowledged = is_acknowledged_among(states, &state_id);
    let record_ids: Vec<Uuid> = moved.records.iter().map(|(id, _)| *id).collect();
    if is_resolved || !is_acknowledged {
        stop_clocks_of_records(&mut *conn, project_id, spec.pending_kind, &record_ids).await?;
    } else {
        // Moving on from an acknowledged state is no new acknowledgement: the clocks run on.
        let acknowledged_now: Vec<Uuid> = (moved.records.iter())
            .filter(|(_, before)| !is_acknowledged_among(states, &before.to_string()))
            .map(|(id, _)| *id)
            .collect();
        start_clocks_of_records(
            &mut *conn,
            project_id,
            spec.pending_kind,
            &acknowledged_now,
            now,
        )
        .await?;
    }
    if !is_resolved && !is_acknowledged {
        return Ok(());
    }
    let reached = Reached {
        spec,
        project_id,
        record_ids: &record_ids,
        is_resolved,
    };
    reached.end_runs(&mut *conn).await?;
    reached.end_pages(&mut *conn, None, now).await
}

/// Each of the runs `ended`, and whether it only waited, tells its record's feed how it ended
/// (`addRunStatusToFeed`), and the workflows that wait for it: but for one that only waited,
/// which ends unheard (`endWaitingRun`). Where they `may_be_told` already, only those tell whose
/// end the feed does not say yet. What cannot be told keeps no other from it, and is the answer.
pub(super) async fn tell_runs_ended(
    feed: Option<PagingFeedDeps<'_>>,
    ended: &[(Uuid, bool)],
    may_be_told: bool,
) -> Result<(), DomainError> {
    let mut answer = Ok(());
    let mut heard: Vec<Uuid> = Vec::new();
    for &(run_id, only_waited) in ended {
        let told = match feed {
            Some(feed) => tell_run_ended(feed, run_id, may_be_told).await,
            None => Ok(true),
        };
        match told {
            Ok(is_news) => heard.extend((is_news && !only_waited).then_some(run_id)),
            Err(error) => answer = Err(DomainError::from(error)),
        }
    }
    let written = ["status", "statusMessage"];
    ou_db_pg::announce_update("OnCallDutyPolicyExecutionLog", &heard, &written).await;
    answer
}

/// Tells of the runs that `change` ended, and that nobody told of, for whoever goes on with it: its
/// server stopped, or ended them with those of many records ([`end_paging_of_many`]). `since` is
/// when the state changed.
pub(crate) async fn tell_runs_ended_before(
    feed: PagingFeedDeps<'_>,
    change: RecordStateChange,
    since: DateTime<Utc>,
) -> Result<(), DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(change.kind) else {
        return Ok(());
    };
    let noun = spec.pending_kind.noun();
    let only_waited = run_ended_while_waiting_message(noun);
    let ended_with = [
        only_waited.clone(),
        run_record_resolved_message(noun),
        run_record_handled_message(noun),
    ];
    let ended: Vec<(Uuid, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT run."_id", run."statusMessage" = $3
           FROM "OnCallDutyPolicyExecutionLog" AS run
           WHERE run."projectId" = $1 AND run."{col}" = $2 AND run."status" = $4
             AND run."statusMessage" = ANY($5) AND run."updatedAt" >= $6
             AND run."deletedAt" IS NULL
           ORDER BY run."createdAt", run."_id""#,
        col = spec.triggered_by_col
    )))
    .bind(change.project_id)
    .bind(change.record_id)
    .bind(only_waited)
    .bind(RUN_COMPLETED)
    .bind(ended_with.as_slice())
    // The clock of the database may be behind this server's.
    .bind(since - TimeDelta::minutes(1))
    .fetch_all(feed.pool)
    .await
    .map_err(pg_err("record_on_call"))?;
    tell_runs_ended(Some(feed), &ended, true).await
}
