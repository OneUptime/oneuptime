//! The clock of a policy that pages again (`acknowledgementTimeoutInMinutes`): since when the
//! record it paged about is acknowledged, and by whom (`OnCallAcknowledgementTimeout`).

use crate::pg::pg_err;
use crate::policy_runs::execute_pending::{
    read_record_lifecycle_state, PendingRecordKind, RecordLifecycleState,
};
use crate::policy_runs::page_again::ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN;
use crate::rules::load_state_definitions;
use crate::state::{is_acknowledged_among, is_resolved_among, DomainError, StateDefinition};
use chrono::{DateTime, Utc};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

/// Starts the clock of every policy that paged about a record acknowledged at `at`
/// (`startClocksOfRecord`), on the policy's latest run about it. A policy that paged again since
/// then has none until somebody answers that page, and a clock that was started later runs on.
pub(crate) async fn start_clocks_of_record(
    pool: &PgPool,
    project_id: Uuid,
    kind: PendingRecordKind,
    record_id: Uuid,
    at: DateTime<Utc>,
) -> Result<(), DomainError> {
    start_clocks_of_records(pool, project_id, kind, &[record_id], at)
        .await
        .map_err(pg_err("acknowledgement_clocks"))
}

/// [`start_clocks_of_record`], of records that were acknowledged together.
pub(crate) async fn start_clocks_of_records(
    executor: impl PgExecutor<'_>,
    project_id: Uuid,
    kind: PendingRecordKind,
    record_ids: &[Uuid],
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    start_clocks(executor, project_id, (kind, record_ids), None, at).await
}

/// Starts the clock of the policy whose latest run about the record is `run_id`, at `at`.
pub(crate) async fn start_clock_of_run(
    pool: &PgPool,
    project_id: Uuid,
    (kind, record_id): (PendingRecordKind, Uuid),
    run_id: Uuid,
    at: DateTime<Utc>,
) -> Result<(), DomainError> {
    start_clocks(pool, project_id, (kind, &[record_id]), Some(run_id), at)
        .await
        .map_err(pg_err("acknowledgement_clocks"))
}

/// Stops the clocks of a record that is resolved, or that nobody has acknowledged any more.
pub(crate) async fn stop_clocks_of_record(
    pool: &PgPool,
    project_id: Uuid,
    kind: PendingRecordKind,
    record_id: Uuid,
) -> Result<(), DomainError> {
    stop_clocks_of_records(pool, project_id, kind, &[record_id])
        .await
        .map_err(pg_err("acknowledgement_clocks"))
}

/// [`stop_clocks_of_record`], of records that moved together.
pub(crate) async fn stop_clocks_of_records(
    executor: impl PgExecutor<'_>,
    project_id: Uuid,
    kind: PendingRecordKind,
    record_ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "acknowledgementTimeoutStartedAt" = NULL, "updatedAt" = NOW()
           WHERE "projectId" = $1 AND "{column}" = ANY($2)
             AND "acknowledgementTimeoutStartedAt" IS NOT NULL AND "deletedAt" IS NULL"#,
        column = kind.run_column()
    )))
    .bind(project_id)
    .bind(record_ids)
    .execute(executor)
    .await
    .map(|_| ())
}

/// Starts a policy's clock again as somebody answers their page of its run at `at`
/// (`onPageAcknowledged`): when the run is the policy's latest about the record, and the record
/// is acknowledged and not resolved.
pub(crate) async fn start_clock_of_answered_run(
    pool: &PgPool,
    run_id: Uuid,
    at: DateTime<Utc>,
) -> Result<(), DomainError> {
    let run: Option<AnsweredRunRow> = sqlx::query_as(
        r#"SELECT "projectId", "triggeredByIncidentId", "triggeredByAlertId",
                  "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("acknowledgement_clocks"))?;
    let Some((project_id, incident, alert, incident_episode, alert_episode)) = run else {
        return Ok(());
    };
    let record = [
        (PendingRecordKind::Incident, incident),
        (PendingRecordKind::Alert, alert),
        (PendingRecordKind::IncidentEpisode, incident_episode),
        (PendingRecordKind::AlertEpisode, alert_episode),
    ]
    .into_iter()
    .find_map(|(kind, id)| Some((kind, id?)));
    let Some((kind, record_id)) = record else {
        return Ok(());
    };
    match read_record_lifecycle_state(pool, project_id, kind, record_id).await? {
        RecordLifecycleState::Acknowledged => {
            start_clock_of_run(pool, project_id, (kind, record_id), run_id, at).await
        }
        _ => Ok(()),
    }
}

/// A run's project, and the record it pages about: an incident, an alert, or an episode of
/// either.
type AnsweredRunRow = (Uuid, Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<Uuid>);

/// Starts the clock of each policy on its latest run about each of the records - only when that is
/// `only_on_run_id`, when given - and stops the clocks of its other runs, so that each policy
/// pages again once. A policy that paged again as often as it may has none, and an observer's
/// page never has.
async fn start_clocks(
    executor: impl PgExecutor<'_>,
    project_id: Uuid,
    (kind, record_ids): (PendingRecordKind, &[Uuid]),
    only_on_run_id: Option<Uuid>,
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let column = kind.run_column();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" AS run
           SET "acknowledgementTimeoutStartedAt" = CASE WHEN run."_id" = policy.latest
                   THEN GREATEST(run."acknowledgementTimeoutStartedAt", $3) END,
               "version" = run."version" + 1,
               "updatedAt" = now()
           FROM (
               SELECT log."onCallDutyPolicyId" AS id, log."{column}" AS record_id,
                      (ARRAY_AGG(log."_id" ORDER BY log."createdAt" DESC, log."_id" DESC))[1] AS latest
               FROM "OnCallDutyPolicyExecutionLog" log
               JOIN "OnCallDutyPolicy" pol ON pol."_id" = log."onCallDutyPolicyId"
               WHERE log."projectId" = $1 AND log."{column}" = ANY($2) AND log."deletedAt" IS NULL
                 AND COALESCE(log."isObserverPage", FALSE) = FALSE
                 AND pol."deletedAt" IS NULL AND COALESCE(pol."isArchived", FALSE) = FALSE
                 AND pol."acknowledgementTimeoutInMinutes" > 0
               GROUP BY log."onCallDutyPolicyId", log."{column}"
               HAVING COALESCE(MAX(log."pageAgainNumber"), 0) < $4
                  AND ($5::uuid IS NOT NULL OR NOT COALESCE(
                      BOOL_OR(log."pageAgainNumber" > 0 AND log."createdAt" > $3), FALSE))
           ) AS policy
           WHERE run."onCallDutyPolicyId" = policy.id AND run."{column}" = policy.record_id
             AND ($5::uuid IS NULL OR policy.latest = $5)
             AND run."projectId" = $1 AND run."{column}" = ANY($2) AND run."deletedAt" IS NULL
             AND COALESCE(run."isObserverPage", FALSE) = FALSE
             AND (run."_id" = policy.latest OR run."acknowledgementTimeoutStartedAt" IS NOT NULL)"#
    )))
    .bind(project_id)
    .bind(record_ids)
    .bind(at)
    .bind(ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN)
    .bind(only_on_run_id)
    .execute(executor)
    .await
    .map(|_| ())
}

/// Who acknowledged a record last (`readAcknowledger`). `None` when nobody did by name: an API
/// key, a workflow.
pub(crate) async fn read_acknowledger(
    pool: &PgPool,
    project_id: Uuid,
    kind: PendingRecordKind,
    record_id: Uuid,
) -> Result<Option<Uuid>, DomainError> {
    let last = read_last_acknowledgement(pool, project_id, kind, record_id).await?;
    Ok(last.and_then(|last| last.by_user_id))
}

/// A record moved on to another state, or a page answered.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Moved {
    /// When.
    pub(crate) at: DateTime<Utc>,
    /// By whom; `None` for an API key, a workflow and OneUptime itself.
    pub(crate) by_user_id: Option<Uuid>,
}

/// When a record was acknowledged and resolved last, and by whom.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LastMoves {
    pub(crate) acknowledgement: Option<Moved>,
    pub(crate) resolution: Option<Moved>,
    /// When it was reopened after that resolution. None while it is resolved.
    pub(crate) reopened_at: Option<DateTime<Utc>>,
}

/// When a record was acknowledged last, and by whom.
pub(crate) async fn read_last_acknowledgement(
    pool: &PgPool,
    project_id: Uuid,
    kind: PendingRecordKind,
    record_id: Uuid,
) -> Result<Option<Moved>, DomainError> {
    let moves = read_last_moves(pool, project_id, kind, record_id).await?;
    Ok(moves.acknowledgement)
}

/// The last moves of a record by its state timeline (`readRecordStanding`): when it was moved to
/// a state that counts as acknowledged, or as resolved, from one that does not. Moving on from
/// there, to a state the project made itself, is no new acknowledgement.
pub(crate) async fn read_last_moves(
    pool: &PgPool,
    project_id: Uuid,
    kind: PendingRecordKind,
    record_id: Uuid,
) -> Result<LastMoves, DomainError> {
    let (timeline, record_column, state_column) = match kind {
        PendingRecordKind::Incident => ("IncidentStateTimeline", "incidentId", "incidentStateId"),
        PendingRecordKind::Alert => ("AlertStateTimeline", "alertId", "alertStateId"),
        PendingRecordKind::IncidentEpisode => (
            "IncidentEpisodeStateTimeline",
            "incidentEpisodeId",
            "incidentStateId",
        ),
        PendingRecordKind::AlertEpisode => (
            "AlertEpisodeStateTimeline",
            "alertEpisodeId",
            "alertStateId",
        ),
    };
    let states = load_state_definitions(pool, kind.state_table(), project_id).await?;
    let latest_first: Vec<TimelineRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{state_column}", "startsAt", "createdByUserId" FROM "{timeline}"
               WHERE "{record_column}" = $1 AND "startsAt" IS NOT NULL AND "deletedAt" IS NULL
               ORDER BY "startsAt" DESC, "createdAt" DESC"#
    )))
    .bind(record_id)
    .fetch_all(pool)
    .await
    .map_err(pg_err("acknowledgement_clocks"))?;
    let last_move_to = |counts: fn(&[StateDefinition], &str) -> bool| {
        let is_there = |(state_id, ..): &&TimelineRow| counts(&states, &state_id.to_string());
        latest_first
            .iter()
            .skip_while(|row| !is_there(row))
            .take_while(is_there)
            .last()
            .map(|&(_, at, by_user_id)| Moved { at, by_user_id })
    };
    let resolution = last_move_to(is_resolved_among);
    let first_since_resolved = latest_first
        .iter()
        .take_while(|(state_id, ..)| !is_resolved_among(&states, &state_id.to_string()))
        .last();
    Ok(LastMoves {
        acknowledgement: last_move_to(is_acknowledged_among),
        resolution,
        reopened_at: resolution.and(first_since_resolved).map(|(_, at, _)| *at),
    })
}

/// A row of a state timeline: the state, since when, and who moved the record there.
type TimelineRow = (Uuid, DateTime<Utc>, Option<Uuid>);
