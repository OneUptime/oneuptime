//! The paging about a record whose acknowledgement or resolve was a mistake: somebody deletes its
//! row from the state timeline, and the record goes back to the state it was in before (#17698).
//!
//! What that state had ended goes on where it was: each policy with the escalation rule that is
//! due next, each person with the rest of their notification rules, and with the SMS messages and
//! calls that were held for them until nobody needed them. The jobs that move runs and pages on
//! take them up within a minute. What had ended for another reason stays as it is.

use crate::escalation::direct_page::DIRECT_PAGE_PAGING_STARTED_MESSAGE;
use crate::escalation::{ON_CALL_PAGE_SENT_STATUS_MESSAGE, PAGING_LEVEL_MESSAGE_START};
use crate::hooks::waiting_message;
use crate::live_notifications::{hold_pages_again, HeldRecord};
use crate::paging_feed::run_text::{
    page_again_status_message, run_ended_while_waiting_message, run_record_handled_message,
    run_record_resolved_message, RUN_COMPLETED, RUN_EXECUTING, RUN_SCHEDULED, RUN_STARTED,
    RUN_WAITING,
};
use crate::paging_feed::runs::tell_run;
use crate::paging_feed::{PagingFeedDeps, RunFeedNews};
use crate::pg::pg_err;
use crate::policy_runs::acknowledgement_clocks::{
    read_last_acknowledgement, start_clock_of_run, stop_clocks_of_record,
};
use crate::policy_runs::ai_holds::AI_HOLD_HANDED_OFF;
use crate::policy_runs::execute_pending::PendingRecordKind;
use crate::policy_runs::page_again::clamp_ack_timeout_minutes;
use crate::policy_runs::user_on_call_pending::load_cover_page_record;
use crate::rules::load_state_definitions;
use crate::state::{is_acknowledged_among, is_resolved_among, DomainError};
use chrono::{DateTime, Utc};
use ou_db_pg::announce_update;
use ou_db_pg::on_call_run_feed::ON_CALL_RUN_EXECUTION_STARTED_MESSAGE;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// A state a record is in no longer, because its row of the state timeline was deleted.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StateTakenBack {
    /// The kind of record.
    pub(crate) kind: PendingRecordKind,
    /// Its project.
    pub(crate) project_id: Uuid,
    /// The record.
    pub(crate) record_id: Uuid,
    /// The state of the row that is gone.
    pub(crate) state_id: Uuid,
    /// Who had moved the record there; none when no person did.
    pub(crate) set_by_user_id: Option<Uuid>,
    /// The state the record is in now.
    pub(crate) state_now: Uuid,
}

/// Goes on with the paging the state `taken_back` had ended. Taken back to a state in which the
/// record is still acknowledged, only pages that an acknowledgement does not end go on, and a
/// policy that pages again when such a record is not resolved in time counts from that
/// acknowledgement.
pub(crate) async fn on_record_state_taken_back(
    pool: &PgPool,
    feed: PagingFeedDeps<'_>,
    taken_back: StateTakenBack,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    let StateTakenBack {
        kind,
        project_id,
        record_id,
        state_id,
        set_by_user_id,
        state_now,
    } = taken_back;
    let states = load_state_definitions(pool, kind.state_table(), project_id).await?;
    let was_resolved = is_resolved_among(&states, &state_id.to_string());
    let was_acknowledged = is_acknowledged_among(&states, &state_id.to_string());
    let state_now = state_now.to_string();
    let is_open = !is_acknowledged_among(&states, &state_now);
    if is_resolved_among(&states, &state_now) || !(was_resolved || was_acknowledged && is_open) {
        return Ok(());
    }

    let ended = Ended {
        kind,
        was_resolved,
        is_open,
        set_by_user_id,
    };
    let runs = runs_about(pool, kind, project_id, record_id).await?;
    let mut policies = HashSet::new();
    let latest: Vec<&RunOfRecord> = runs
        .iter()
        .filter(|run| policies.insert((run.policy_id.unwrap_or(run.id), run.is_observer_page)))
        .collect();
    let going_on: HashMap<Uuid, GoesOnAs> = latest
        .iter()
        .filter(|run| ended.has_ended(run))
        .map(|run| (run.id, ended.goes_on_as(run, now)))
        .collect();
    let pages = pages_going_on(pool, &ended, (project_id, record_id), &runs, &going_on).await?;
    let record = (project_id, kind, record_id);
    let went_on = go_on(pool, record, &going_on, &pages, now).await?;

    if is_open {
        stop_clocks_of_record(pool, project_id, kind, record_id).await?;
    } else if let Some(last) = read_last_acknowledgement(pool, project_id, kind, record_id).await? {
        for run in latest.iter().filter(|run| {
            !run.is_observer_page && !run.is_paging() && !going_on.contains_key(&run.id)
        }) {
            let since = run
                .acknowledged_at
                .map_or(last.at, |answered_at| answered_at.max(last.at));
            start_clock_of_run(pool, project_id, (kind, record_id), run.id, since).await?;
        }
    }

    for run in latest.iter().rev().filter(|run| went_on.contains(&run.id)) {
        // One that waited for OneUptime AI starts now, before its moment, and says why.
        let is_started = going_on
            .get(&run.id)
            .is_some_and(|goes_on| goes_on.early_start_reason.is_some());
        let news = if is_started {
            RunFeedNews::StartedFromWaiting
        } else {
            RunFeedNews::GoesOn { was_resolved }
        };
        tell_run(feed, run.id, news).await;
    }
    Ok(())
}

/// The state that is gone, and where it leaves the record.
#[derive(Debug, Clone, Copy)]
struct Ended {
    kind: PendingRecordKind,
    /// It had resolved the record; else it had acknowledged it.
    was_resolved: bool,
    /// Nobody has acknowledged the record now.
    is_open: bool,
    set_by_user_id: Option<Uuid>,
}

impl Ended {
    /// Whether it had ended `run`, by what the run says of its end.
    fn has_ended(&self, run: &RunOfRecord) -> bool {
        if run.is_policy_gone || run.status != RUN_COMPLETED {
            return false;
        }
        let noun = self.kind.noun();
        let message = run.status_message.as_str();
        if message == run_record_resolved_message(noun)
            || message == run_ended_while_waiting_message(noun)
        {
            return self.is_open || run.ends_only_by_answer;
        }
        // The answer to one of its pages had ended it too, and is said of it.
        let is_handled =
            run.acknowledged_at.is_some() || message == run_record_handled_message(noun);
        is_handled
            && self.is_open
            && (!run.ends_only_by_answer || self.was_answered_by_mistake(run.acknowledged_by))
    }

    /// Whether an answer goes with the state: whoever gave it had set that state too, or nobody
    /// is known to have given it.
    fn was_answered_by_mistake(&self, answered_by: Option<Uuid>) -> bool {
        answered_by.is_none() || self.is_open && answered_by == self.set_by_user_id
    }

    /// How `run`, which it had ended, goes on.
    fn goes_on_as(&self, run: &RunOfRecord, now: DateTime<Utc>) -> GoesOnAs {
        let noun = self.kind.noun();
        let has_waited = run.status_message == run_ended_while_waiting_message(noun);
        if has_waited && !run.has_waited_for_ai {
            return GoesOnAs {
                status: RUN_WAITING,
                status_message: waiting_message(run.paging_starts_at.unwrap_or(now), now),
                ended_with: run.status_message.clone(),
                early_start_reason: None,
            };
        }
        let paging_again = clamp_ack_timeout_minutes(run.page_again_after_minutes)
            .filter(|_| run.page_again_number > 0)
            .map(|minutes| page_again_status_message(run.page_again_number.into(), minutes));
        let status_message = if run.policy_id.is_none() {
            DIRECT_PAGE_PAGING_STARTED_MESSAGE.to_string()
        } else if let Some(paging_again) = paging_again {
            paging_again
        } else if let Some(level) = &run.level_name {
            // The worker finds the people of the level that were not paged yet.
            format!("{PAGING_LEVEL_MESSAGE_START}'{level}'.")
        } else {
            ON_CALL_RUN_EXECUTION_STARTED_MESSAGE.to_string()
        };
        let state = if self.was_resolved {
            "resolved"
        } else {
            "acknowledged"
        };
        GoesOnAs {
            status: RUN_EXECUTING,
            status_message,
            ended_with: run.status_message.clone(),
            early_start_reason: has_waited.then(|| format!("The {noun} is no longer {state}.")),
        }
    }
}

/// How a run goes on.
#[derive(Debug)]
struct GoesOnAs {
    status: &'static str,
    status_message: String,
    /// What it said as it ended.
    ended_with: String,
    /// Why it pages before its moment, when it had waited for OneUptime AI.
    early_start_reason: Option<String>,
}

/// A run about the record.
#[derive(Debug)]
struct RunOfRecord {
    id: Uuid,
    /// None for a page of people by hand.
    policy_id: Option<Uuid>,
    /// Its policy was archived or deleted since: it pages nobody.
    is_policy_gone: bool,
    status: String,
    status_message: String,
    is_observer_page: bool,
    /// It goes on when the record is acknowledged, until somebody it paged answers.
    ends_only_by_answer: bool,
    page_again_number: i32,
    page_again_after_minutes: Option<i32>,
    acknowledged_by: Option<Uuid>,
    acknowledged_at: Option<DateTime<Utc>>,
    /// The escalation rule it was on.
    level_name: Option<String>,
    paging_starts_at: Option<DateTime<Utc>>,
    has_waited_for_ai: bool,
}

impl RunOfRecord {
    fn is_paging(&self) -> bool {
        [RUN_SCHEDULED, RUN_STARTED, RUN_EXECUTING].contains(&self.status.as_str())
    }
}

impl FromRow<'_, PgRow> for RunOfRecord {
    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            policy_id: row.try_get("onCallDutyPolicyId")?,
            is_policy_gone: row.try_get("isPolicyGone")?,
            status: row.try_get("status")?,
            status_message: row.try_get("statusMessage")?,
            is_observer_page: row.try_get("isObserverPage")?,
            ends_only_by_answer: row.try_get("endsOnlyByAnswer")?,
            page_again_number: row.try_get("pageAgainNumber")?,
            page_again_after_minutes: row.try_get("acknowledgementTimeoutInMinutes")?,
            acknowledged_by: row.try_get("acknowledgedByUserId")?,
            acknowledged_at: row.try_get("acknowledgedAt")?,
            level_name: row.try_get("levelName")?,
            paging_starts_at: row.try_get("pagingStartsAt")?,
            has_waited_for_ai: row.try_get("hasWaitedForAi")?,
        })
    }
}

/// The runs about the record, the latest first. A test page is none of them.
async fn runs_about(
    pool: &PgPool,
    kind: PendingRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Vec<RunOfRecord>, DomainError> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT run."_id", run."onCallDutyPolicyId",
                  run."onCallDutyPolicyId" IS NOT NULL
                      AND COALESCE(policy."isArchived", policy."_id" IS NULL) AS "isPolicyGone",
                  COALESCE(run."status", '') AS "status",
                  COALESCE(run."statusMessage", '') AS "statusMessage",
                  COALESCE(run."isObserverPage", FALSE) AS "isObserverPage",
                  COALESCE(run."pageAgainNumber", 0) > 0
                      OR COALESCE(run."isObserverPage", FALSE)
                      OR (run."triggeredByUserId" IS NOT NULL
                          AND run."triggeredByWorkflowId" IS NULL) AS "endsOnlyByAnswer",
                  COALESCE(run."pageAgainNumber", 0) AS "pageAgainNumber",
                  policy."acknowledgementTimeoutInMinutes",
                  run."acknowledgedByUserId", run."acknowledgedAt",
                  CASE WHEN level."_id" IS NOT NULL THEN COALESCE(level."name", '') END AS "levelName",
                  run."pagingStartsAt",
                  run."aiHoldOutcome" IS NOT NULL AS "hasWaitedForAi"
           FROM "OnCallDutyPolicyExecutionLog" run
           LEFT JOIN "OnCallDutyPolicy" policy
               ON policy."_id" = run."onCallDutyPolicyId" AND policy."deletedAt" IS NULL
           LEFT JOIN "OnCallDutyPolicyEscalationRule" level
               ON level."_id" = run."lastExecutedEscalationRuleId" AND level."deletedAt" IS NULL
           WHERE run."projectId" = $1 AND run."{column}" = $2 AND run."deletedAt" IS NULL
             AND run."testPageRecordKind" IS NULL
             AND COALESCE(run."userNotificationEventType", '') <> 'Test Page'
           ORDER BY run."createdAt" DESC, run."_id" DESC"#,
        column = kind.run_column()
    )))
    .bind(project_id)
    .bind(record_id)
    .fetch_all(pool)
    .await
    .map_err(pg_err("state_taken_back"))
}

/// The pages of people that go on, and the runs whose pages may.
#[derive(Debug, Default)]
struct PagesGoingOn {
    page_ids: Vec<Uuid>,
    run_ids: Vec<Uuid>,
    /// Those pages of other runs were left to, each with what these say of it.
    covers: Vec<(Uuid, String)>,
}

/// Each person's latest page about the record that the state had ended. One whose rules had all
/// run, or that the person escalated, was over by itself.
async fn pages_going_on(
    pool: &PgPool,
    ended: &Ended,
    (project_id, record_id): (Uuid, Uuid),
    runs: &[RunOfRecord],
    going_on: &HashMap<Uuid, GoesOnAs>,
) -> Result<PagesGoingOn, DomainError> {
    // A run whose levels were all paged may be over, and a page of it not.
    let may_go_on: HashMap<Uuid, &RunOfRecord> = runs
        .iter()
        .filter(|run| {
            let is_wanted = if run.ends_only_by_answer {
                run.acknowledged_at.is_none()
            } else {
                ended.is_open
            };
            !run.is_policy_gone && (is_wanted || going_on.contains_key(&run.id))
        })
        .map(|run| (run.id, run))
        .collect();
    let latest: Vec<(Uuid, Option<Uuid>, Option<Uuid>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "onCallDutyPolicyExecutionLogId", "acknowledgedByUserId"
               FROM (
                   SELECT DISTINCT ON (page."userId") page.*
                   FROM "UserOnCallLog" page
                   WHERE page."projectId" = $1 AND page."{column}" = $2
                     AND page."deletedAt" IS NULL AND page."mergedIntoUserOnCallLogId" IS NULL
                     AND page."status" <> 'Error'
                     AND COALESCE(page."userNotificationEventType", '') <> 'Test Page'
                   ORDER BY page."userId", page."createdAt" DESC, page."_id" DESC
               ) AS latest
               WHERE "status" = 'Completed'
                 AND ("acknowledgedAt" IS NOT NULL OR "statusMessage" LIKE '%acknowledged.'
                      OR "statusMessage" LIKE '%resolved.')"#,
            column = ended.kind.run_column()
        )))
        .bind(project_id)
        .bind(record_id)
        .fetch_all(pool)
        .await
        .map_err(pg_err("state_taken_back"))?;
    let page_ids = latest
        .into_iter()
        .filter(|(_, run_id, answered_by)| {
            run_id
                .and_then(|run_id| may_go_on.get(&run_id))
                .is_some_and(|run| {
                    !run.ends_only_by_answer || ended.was_answered_by_mistake(*answered_by)
                })
        })
        .map(|(page_id, _, _)| page_id)
        .collect();
    let mut going_on = PagesGoingOn {
        page_ids,
        run_ids: may_go_on.into_keys().collect(),
        covers: Vec::new(),
    };
    let covers: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "mergedIntoUserOnCallLogId" FROM "UserOnCallLog"
           WHERE "mergedIntoUserOnCallLogId" = ANY($1)
             AND "onCallDutyPolicyExecutionLogId" = ANY($2)
             AND "status" = 'Completed' AND "deletedAt" IS NULL
             AND ("acknowledgedAt" IS NOT NULL OR "statusMessage" LIKE '%acknowledged.'
                  OR "statusMessage" LIKE '%resolved.')"#,
    )
    .bind(&going_on.page_ids)
    .bind(&going_on.run_ids)
    .fetch_all(pool)
    .await
    .map_err(pg_err("state_taken_back"))?;
    for page_id in covers {
        let cover = load_cover_page_record(pool, page_id, record_id)
            .await
            .map_err(pg_err("state_taken_back"))?;
        if let Some(cover) = cover {
            let paged_by = ou_notifications::get_on_call_page_cover_name(&cover.run);
            let said = ou_notifications::get_on_call_page_merged_line(&paged_by);
            going_on.covers.push((page_id, said));
        }
    }
    Ok(going_on)
}

/// Writes that the runs and the pages go on, all of them or none, and answers which runs do. One
/// that somebody else wrote meanwhile is left alone.
async fn go_on(
    pool: &PgPool,
    record: HeldRecord,
    going_on: &HashMap<Uuid, GoesOnAs>,
    pages: &PagesGoingOn,
    now: DateTime<Utc>,
) -> Result<HashSet<Uuid>, DomainError> {
    let mut tx = pool.begin().await.map_err(pg_err("state_taken_back"))?;
    let mut went_on = HashSet::with_capacity(going_on.len());
    for (run_id, goes_on) in going_on {
        // One that has paged no level pages its first at once.
        let written = sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "status" = $2,
                   "statusMessage" = $3,
                   "acknowledgedByUserId" = NULL,
                   "acknowledgedByTeamId" = NULL,
                   "acknowledgedAt" = NULL,
                   "lastEscalationRuleExecutedAt" =
                       CASE WHEN "onCallDutyPolicyId" IS NOT NULL
                                 AND "lastExecutedEscalationRuleId" IS NULL THEN $5
                            ELSE "lastEscalationRuleExecutedAt" END,
                   "executeNextEscalationRuleInMinutes" =
                       CASE WHEN "lastExecutedEscalationRuleId" IS NULL THEN 0
                            ELSE "executeNextEscalationRuleInMinutes" END,
                   "pagingStartsAt" =
                       CASE WHEN $6::text IS NOT NULL THEN LEAST("pagingStartsAt", $5)
                            ELSE "pagingStartsAt" END,
                   "pagingStartedEarlyReason" = COALESCE($6, "pagingStartedEarlyReason"),
                   "aiHoldOutcome" = CASE WHEN $6::text IS NOT NULL THEN $7 ELSE "aiHoldOutcome" END,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "status" = 'Execution Completed' AND "statusMessage" = $4
                 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(goes_on.status)
        .bind(&goes_on.status_message)
        .bind(&goes_on.ended_with)
        .bind(now)
        .bind(&goes_on.early_start_reason)
        .bind(AI_HOLD_HANDED_OFF)
        .execute(&mut *tx)
        .await
        .map_err(pg_err("state_taken_back"))?;
        if written.rows_affected() > 0 {
            went_on.insert(*run_id);
        }
    }

    // The line that paged somebody says that they answered: it says again that they are paged.
    sqlx::query(
        r#"WITH page AS (
               UPDATE "UserOnCallLog"
               SET "status" = 'Executing', "statusMessage" = $2,
                   "acknowledgedByUserId" = NULL, "acknowledgedAt" = NULL,
                   "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = ANY($1) AND "status" = 'Completed' AND "deletedAt" IS NULL
               RETURNING "onCallDutyPolicyExecutionLogTimelineId" AS line_id
           )
           UPDATE "OnCallDutyPolicyExecutionLogTimeline" AS line
           SET "status" = 'Notification Sent', "statusMessage" = $2,
               "isAcknowledged" = FALSE, "acknowledgedAt" = NULL,
               "version" = line."version" + 1, "updatedAt" = now()
           FROM page
           WHERE line."_id" = page.line_id AND line."status" = 'Successfully Acknowledged'"#,
    )
    .bind(&pages.page_ids)
    .bind(ON_CALL_PAGE_SENT_STATUS_MESSAGE)
    .execute(&mut *tx)
    .await
    .map_err(pg_err("state_taken_back"))?;
    // The pages of other policies that had left the person to one of these do so again.
    for (cover_id, said) in &pages.covers {
        sqlx::query(
            r#"WITH page AS (
                   UPDATE "UserOnCallLog"
                   SET "status" = 'Already Paged', "statusMessage" = $3,
                       "acknowledgedByUserId" = NULL, "acknowledgedAt" = NULL,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "mergedIntoUserOnCallLogId" = $1
                     AND "onCallDutyPolicyExecutionLogId" = ANY($2)
                     AND "status" = 'Completed' AND "deletedAt" IS NULL
                     AND ("acknowledgedAt" IS NOT NULL OR "statusMessage" LIKE '%acknowledged.'
                          OR "statusMessage" LIKE '%resolved.')
                   RETURNING "onCallDutyPolicyExecutionLogTimelineId" AS line_id
               )
               UPDATE "OnCallDutyPolicyExecutionLogTimeline" AS line
               SET "status" = 'Already Paged', "statusMessage" = $3,
                   "isAcknowledged" = FALSE, "acknowledgedAt" = NULL,
                   "version" = line."version" + 1, "updatedAt" = now()
               FROM page
               WHERE line."_id" = page.line_id AND line."status" = 'Successfully Acknowledged'"#,
        )
        .bind(cover_id)
        .bind(&pages.run_ids)
        .bind(said)
        .execute(&mut *tx)
        .await
        .map_err(pg_err("state_taken_back"))?;
    }
    hold_pages_again(&mut tx, record)
        .await
        .map_err(pg_err("state_taken_back"))?;
    tx.commit().await.map_err(pg_err("state_taken_back"))?;
    // One that waits again had ended unheard, too.
    let paging: Vec<Uuid> = (going_on.iter())
        .filter(|(run_id, goes_on)| went_on.contains(run_id) && goes_on.status == RUN_EXECUTING)
        .map(|(run_id, _)| *run_id)
        .collect();
    let written = ["status", "statusMessage"];
    announce_update("OnCallDutyPolicyExecutionLog", &paging, &written).await;
    Ok(went_on)
}
