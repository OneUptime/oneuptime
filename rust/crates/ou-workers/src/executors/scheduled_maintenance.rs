//! The scheduled maintenance jobs that move an event on at its time:
//! `ScheduledMaintenance:ChangeStateToOngoing` starts every event waiting for
//! its Starts At once that time has passed, and
//! `ScheduledMaintenance:ChangeStateToEnded` ends every event in progress
//! once its Ends At has (Node's `Jobs/ScheduledMaintenance/ChangeStateTo*.ts`).
//!
//! An event waits to start in its project's scheduled state, or in a state of
//! the project's own placed after Scheduled and before Ongoing ("Confirmed");
//! it is in progress in the ongoing state, or in a state of its own placed
//! after Ongoing and before Ended ("Verifying"). A state placed before
//! Scheduled, a draft or an approval step, waits for a person
//! (`ScheduledMaintenanceStartUtil`). The events are read in id order, 500 at
//! a time, and each is moved on its own: one that fails is logged and tried
//! again on the next run, while the events after it are still moved.

use crate::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{
    bump_cache_generations, describe, failed, root, table, ExecutorDeps,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::list_order::in_list_order;
use ou_db_pg::CreateBy;
use ou_runtime::job_failures::one_failed;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The events read at a time (the job's `BATCH_SIZE`).
const BATCH_SIZE: usize = 500;

/// `MonitorMaintenanceSuppression`'s generations: a project's resources under
/// an ongoing maintenance, which every move of an event changes.
const SUPPRESSION_NAMESPACE: &str = "monitor-maintenance-suppression-generation";
const SUPPRESSION_DESCRIPTION: &str = "ongoing maintenance resources";
const SUPPRESSION_GENERATION_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// A built-in kind of state, in its place in a project's list (`STATE_LISTS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuiltIn {
    Scheduled,
    Ongoing,
    Ended,
    Completed,
}

/// The built-in kinds from the top of the list down.
const BUILT_INS: [BuiltIn; 4] = [
    BuiltIn::Scheduled,
    BuiltIn::Ongoing,
    BuiltIn::Ended,
    BuiltIn::Completed,
];

impl BuiltIn {
    /// The state's flag that marks it as this kind.
    fn flag(self) -> &'static str {
        match self {
            Self::Scheduled => "isScheduledState",
            Self::Ongoing => "isOngoingState",
            Self::Ended => "isEndedState",
            Self::Completed => "isResolvedState",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// One of the two moves: what events it is for and the state it moves them to.
#[derive(Debug)]
struct StateChange {
    job_name: &'static str,
    /// The phase the events are in: waiting to start (placed at Scheduled) or
    /// in progress (placed at Ongoing).
    from: BuiltIn,
    /// The project's state the events are moved to.
    to: BuiltIn,
    /// The event's time that is due.
    due_column: &'static str,
    /// The event's own say on whether status page subscribers are told.
    notify_column: &'static str,
    /// What the failure log says the event could not be.
    done: &'static str,
}

const TO_ONGOING: StateChange = StateChange {
    job_name: "ScheduledMaintenance:ChangeStateToOngoing",
    from: BuiltIn::Scheduled,
    to: BuiltIn::Ongoing,
    due_column: "startsAt",
    notify_column: "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
    done: "started",
};

const TO_ENDED: StateChange = StateChange {
    job_name: "ScheduledMaintenance:ChangeStateToEnded",
    from: BuiltIn::Ongoing,
    to: BuiltIn::Ended,
    due_column: "endsAt",
    notify_column: "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
    done: "ended",
};

/// Registers the scheduled maintenance executors on `registry`.
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    for change in [&TO_ONGOING, &TO_ENDED] {
        registry.register_job(
            change.job_name,
            Arc::new(ChangeStateExecutor {
                deps: deps.clone(),
                change,
            }),
        );
    }
}

/// Runs one of the two moves.
#[derive(Debug)]
struct ChangeStateExecutor {
    deps: ExecutorDeps,
    change: &'static StateChange,
}

#[async_trait]
impl DomainJobExecutor for ChangeStateExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let moved = change_state_of_due_events(&self.deps, self.change, &ctx.deadline).await?;
        Ok(JobExecutionResult {
            records_processed: moved,
            summary: format!("{}: {moved} events moved", self.change.job_name),
        })
    }
}

/// A state of a project, as `toStateListRow` reads it for these jobs: its id,
/// its place, and the built-in kinds it is flagged as. The reads never carry
/// `createdAt`, so states in the same place are ordered by id alone.
#[derive(Debug, Clone)]
struct StateRow {
    id: Uuid,
    order: i64,
    flags: [bool; 4],
}

impl StateRow {
    fn read(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            order: i64::from(row.try_get::<i16, _>("order")?),
            flags: [
                row.try_get("isScheduledState")?,
                row.try_get("isOngoingState")?,
                row.try_get("isEndedState")?,
                row.try_get("isResolvedState")?,
            ],
        })
    }

    fn is(&self, built_in: BuiltIn) -> bool {
        self.flags[built_in.index()]
    }

    /// A state the project added itself: none of the built-in kinds.
    fn is_of_its_own(&self) -> bool {
        !self.flags.contains(&true)
    }
}

/// The state that is each built-in kind (`getStateListBuiltInRows`): the first
/// flagged so, in the list's order, which has two at one place as they were read.
fn built_in_rows(states: &[StateRow]) -> [Option<&StateRow>; 4] {
    let mut sorted: Vec<&StateRow> = states.iter().collect();
    sorted.sort_by_key(|state| state.order);
    let mut rows: [Option<&StateRow>; 4] = [None; 4];
    for state in sorted {
        for built_in in BUILT_INS {
            if state.is(built_in) && rows[built_in.index()].is_none() {
                rows[built_in.index()] = Some(state);
            }
        }
    }
    rows
}

/// The project's state of the `built_in` kind (`getOngoingState`, `getEndedState`).
fn built_in_state(states: &[StateRow], built_in: BuiltIn) -> Option<Uuid> {
    built_in_rows(states)[built_in.index()].map(|state| state.id)
}

/// The last built-in kind placed at or above `state` (`getStateListReachedBuiltIn`):
/// the phase a state of the project's own is in.
fn reached_built_in(states: &[StateRow], state: &StateRow) -> Option<BuiltIn> {
    let rows = built_in_rows(states);
    BUILT_INS
        .into_iter()
        .rev()
        .find(|built_in| rows[built_in.index()].is_some_and(|row| state.order >= row.order))
}

/// Which events a read asks for, by their current state.
#[derive(Debug)]
enum EventQuery {
    /// Events in every project's state of the kind (`currentScheduledMaintenanceState`).
    InBuiltIn(BuiltIn),
    /// Events in these states of the projects' own (`currentScheduledMaintenanceStateId`).
    InStates(Vec<Uuid>),
}

/// The projects with a state of their own, which only its place can tell the phase of.
const PROJECTS_WITH_STATES_OF_THEIR_OWN_SQL: &str = r#"SELECT DISTINCT "projectId"
FROM "ScheduledMaintenanceState"
WHERE "deletedAt" IS NULL
  AND "isScheduledState" = false
  AND "isOngoingState" = false
  AND "isEndedState" = false
  AND "isResolvedState" = false"#;

/// Every state of these projects, the top of a project's list before the rest of it
/// (`getAllScheduledMaintenanceStates`).
async fn states_of_projects(
    deps: &ExecutorDeps,
    project_ids: &[Uuid],
) -> Result<Vec<PgRow>, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT _id, "projectId", "order", "isScheduledState",
             "isOngoingState", "isEndedState", "isResolvedState"
           FROM "ScheduledMaintenanceState"
           WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL
           ORDER BY {}"#,
        in_list_order("ScheduledMaintenanceState")
    )))
    .bind(project_ids)
    .fetch_all(&deps.pool)
    .await
}

/// The queries for the events in the `phase` in every project at once
/// (`getEventQueriesOfEveryProject`): the built-in state by its flag, and the
/// states projects added themselves by their ids, where their place is in the
/// phase.
async fn event_queries_of_every_project(
    deps: &ExecutorDeps,
    phase: BuiltIn,
) -> Result<Vec<EventQuery>, HandlerError> {
    let mut queries = vec![EventQuery::InBuiltIn(phase)];
    let project_ids: Vec<Uuid> = sqlx::query_scalar(PROJECTS_WITH_STATES_OF_THEIR_OWN_SQL)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
    if project_ids.is_empty() {
        return Ok(queries);
    }
    let rows = states_of_projects(deps, &project_ids)
        .await
        .map_err(failed)?;
    let mut states_by_project: HashMap<Uuid, Vec<StateRow>> = HashMap::new();
    for row in &rows {
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let state = StateRow::read(row).map_err(failed)?;
        states_by_project.entry(project_id).or_default().push(state);
    }
    let mut own_state_ids = Vec::new();
    for states in states_by_project.values() {
        for state in states {
            if state.is_of_its_own() && reached_built_in(states, state) == Some(phase) {
                own_state_ids.push(state.id);
            }
        }
    }
    if !own_state_ids.is_empty() {
        queries.push(EventQuery::InStates(own_state_ids));
    }
    Ok(queries)
}

/// An event that is due.
#[derive(Debug)]
struct DueEvent {
    id: Uuid,
    project_id: Uuid,
}

/// A project's target state and the states from which events are still eligible to move.
#[derive(Debug)]
struct ProjectStates {
    target: Option<Uuid>,
    from_state_ids: HashSet<Uuid>,
}

/// The next page of events of `query` whose time is before `now`, after `after_id`.
async fn due_events(
    deps: &ExecutorDeps,
    change: &StateChange,
    query: &EventQuery,
    now: DateTime<Utc>,
    after_id: Option<Uuid>,
) -> Result<Vec<DueEvent>, HandlerError> {
    let (join, state_condition) = match query {
        EventQuery::InBuiltIn(built_in) => (
            r#"INNER JOIN "ScheduledMaintenanceState" st
  ON st._id = sm."currentScheduledMaintenanceStateId" AND st."deletedAt" IS NULL"#,
            format!(r#"st."{}" = true"#, built_in.flag()),
        ),
        EventQuery::InStates(_) => (
            "",
            r#"sm."currentScheduledMaintenanceStateId" = ANY($3)"#.to_string(),
        ),
    };
    let sql = format!(
        r#"SELECT sm._id, sm."projectId"
FROM "ScheduledMaintenance" sm
{join}
WHERE sm."deletedAt" IS NULL
  AND {state_condition}
  AND sm."{due}" < $1
  AND ($2::uuid IS NULL OR sm._id > $2)
ORDER BY sm._id ASC
LIMIT {BATCH_SIZE}"#,
        due = change.due_column,
    );
    let mut read = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(now)
        .bind(after_id);
    if let EventQuery::InStates(ids) = query {
        read = read.bind(ids);
    }
    let rows = read.fetch_all(&deps.pool).await.map_err(failed)?;
    rows.iter()
        .map(|row| {
            Ok(DueEvent {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(failed)
}

/// Moves every event of `change` that is due, until `deadline` passes, and
/// counts the events it moved or found moved already.
async fn change_state_of_due_events(
    deps: &ExecutorDeps,
    change: &StateChange,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let queries = event_queries_of_every_project(deps, change.from).await?;
    let now = Utc::now();
    let mut events_read: HashSet<Uuid> = HashSet::new();
    let mut states_by_project: HashMap<Uuid, ProjectStates> = HashMap::new();
    let mut moved = 0;

    for query in queries.iter().take_while(|_| !deadline.has_passed()) {
        let mut after_id = None;
        while !deadline.has_passed() {
            let events = due_events(deps, change, query, now, after_id).await?;
            // An event is moved once a run, whichever read finds it first.
            let unread = events
                .iter()
                .take_while(|_| !deadline.has_passed())
                .filter(|event| events_read.insert(event.id));
            for event in unread {
                match move_event(deps, change, event, &mut states_by_project).await {
                    Ok(true) => moved += 1,
                    Ok(false) => {}
                    Err(err) => {
                        tracing::error!(
                            project_id = %event.project_id,
                            scheduled_maintenance_id = %event.id,
                            "Scheduled maintenance event {} of project {} could not be {} on time; it is tried again on the next run, and the events after it are moved: {err}",
                            event.id,
                            event.project_id,
                            change.done,
                        );
                        one_failed("maintenance events", &err);
                        // Counted too, for whoever runs OneUptime
                        // (`ScheduledMaintenanceStateChangeFailures`).
                        ou_runtime::app_metrics::notification::count_maintenance_state_change_failure(
                            matches!(change.to, BuiltIn::Ongoing),
                        );
                    }
                }
            }
            match events.last() {
                Some(last) if events.len() == BATCH_SIZE => after_id = Some(last.id),
                _ => break,
            }
        }
    }
    Ok(moved)
}

/// Moves `event` to its project's state of the kind `change` moves to, read once
/// per project on each run; an event whose project has none, or that is no longer
/// due or in the expected phase when its turn comes, is left as it is.
async fn move_event(
    deps: &ExecutorDeps,
    change: &StateChange,
    event: &DueEvent,
    states_by_project: &mut HashMap<Uuid, ProjectStates>,
) -> Result<bool, String> {
    if let Entry::Vacant(slot) = states_by_project.entry(event.project_id) {
        let states = states_of_projects(deps, &[event.project_id])
            .await
            .map_err(describe)?
            .iter()
            .map(StateRow::read)
            .collect::<Result<Vec<_>, _>>()
            .map_err(describe)?;
        let target = built_in_state(&states, change.to);
        let from_state_ids = states
            .iter()
            .filter(|state| {
                state.is(change.from)
                    || (state.is_of_its_own()
                        && reached_built_in(&states, state) == Some(change.from))
            })
            .map(|state| state.id)
            .collect();
        slot.insert(ProjectStates {
            target,
            from_state_ids,
        });
    }
    let Some(project_states) = states_by_project.get(&event.project_id) else {
        return Ok(false);
    };
    let Some(state_id) = project_states.target else {
        return Ok(false);
    };
    change_scheduled_maintenance_state(
        deps,
        change,
        event.project_id,
        event.id,
        state_id,
        &project_states.from_state_ids,
    )
    .await
}

/// `ScheduledMaintenanceService.changeScheduledMaintenanceState`, as the jobs call
/// it (subscribers not told yet, owners to be told): re-reads the event right before
/// moving so a postponed or already-ended event is left alone; then creates (or
/// resumes, #17760) the timeline entry. Any fallback timeline/state sync after
/// create only closes strictly earlier open entries and only writes the event's
/// state when the job's own entry is still the latest one (#21646).
async fn change_scheduled_maintenance_state(
    deps: &ExecutorDeps,
    change: &StateChange,
    project_id: Uuid,
    event_id: Uuid,
    state_id: Uuid,
    from_state_ids: &HashSet<Uuid>,
) -> Result<bool, String> {
    let read_sql = format!(
        r#"SELECT sm."currentScheduledMaintenanceStateId",
  sm."{due}",
  sm."{notify}",
  last."_id",
  last."scheduledMaintenanceStateId"
FROM "ScheduledMaintenance" sm
LEFT JOIN LATERAL (
  SELECT t."_id", t."scheduledMaintenanceStateId"
  FROM "ScheduledMaintenanceStateTimeline" t
  WHERE t."scheduledMaintenanceId" = sm."_id" AND t."projectId" = $2 AND t."deletedAt" IS NULL
  ORDER BY t."startsAt" DESC NULLS LAST, t."createdAt" DESC, t."_id" DESC
  LIMIT 1) last ON TRUE
WHERE sm."_id" = $1 AND sm."projectId" = $2 AND sm."deletedAt" IS NULL"#,
        due = change.due_column,
        notify = change.notify_column,
    );
    type EventStateRow = (
        Uuid,
        Option<DateTime<Utc>>,
        bool,
        Option<Uuid>,
        Option<Uuid>,
    );
    let states: Option<EventStateRow> = sqlx::query_as(sqlx::AssertSqlSafe(read_sql.as_str()))
        .bind(event_id)
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(describe)?;
    let Some((state_of_event, due_at, notify_subscribers, last_entry, last_state)) = states else {
        return Ok(false);
    };
    if state_of_event == state_id || !from_state_ids.contains(&state_of_event) {
        return Ok(false);
    }

    let now = Utc::now();
    let resuming = last_entry.filter(|_| last_state == Some(state_id));
    if resuming.is_none() && due_at.is_none_or(|due| due >= now) {
        return Ok(false);
    }

    bump_cache_generations(
        deps,
        SUPPRESSION_NAMESPACE,
        SUPPRESSION_DESCRIPTION,
        &[project_id.to_string()],
        SUPPRESSION_GENERATION_TTL,
    )
    .await;

    let timeline_table = table("ScheduledMaintenanceStateTimeline")?;
    let entry = match resuming {
        Some(entry) => {
            let go_on = CreateBy::new(Map::new(), root());
            deps.service
                .go_on_with_create(timeline_table, entry, go_on, Value::Null)
                .await
                .map_err(describe)?;
            Some(entry)
        }
        None => {
            let mut timeline = Map::new();
            timeline.insert("scheduledMaintenanceId".into(), json!(event_id.to_string()));
            timeline.insert(
                "scheduledMaintenanceStateId".into(),
                json!(state_id.to_string()),
            );
            timeline.insert("projectId".into(), json!(project_id.to_string()));
            timeline.insert("startsAt".into(), json!(now.to_rfc3339()));
            timeline.insert("isOwnerNotified".into(), json!(false));
            timeline.insert("subscriberNotificationStatus".into(), json!("Pending"));
            timeline.insert(
                "shouldStatusPageSubscribersBeNotified".into(),
                json!(notify_subscribers),
            );
            let created = deps
                .service
                .create(timeline_table, timeline, &root(), Vec::new())
                .await
                .map_err(describe)?;
            let entry = created.record.get("_id").and_then(Value::as_str);
            entry.and_then(|entry| Uuid::parse_str(entry).ok())
        }
    };

    // When `ScheduledMaintenanceStateTimelineHooks` is not registered (e.g., standalone
    // `ou-workers` runs/tests), close strictly earlier open rows and sync
    // `currentScheduledMaintenanceStateId` ONLY while `entry` is still the latest timeline row,
    // so a concurrent move by a person (e.g. to Ended or Completed) is never overwritten or
    // given an `endsAt` earlier than its `startsAt`.
    if let Some(entry) = entry {
        sqlx::query(
            r#"UPDATE "ScheduledMaintenanceStateTimeline" t
               SET "endsAt" = COALESCE(e."startsAt", e."createdAt"),
                   "updatedAt" = NOW(),
                   "version" = t."version" + 1
               FROM "ScheduledMaintenanceStateTimeline" e
               WHERE e."_id" = $2
                 AND e."deletedAt" IS NULL
                 AND t."scheduledMaintenanceId" = $1
                 AND t."_id" <> e."_id"
                 AND t."endsAt" IS NULL
                 AND t."deletedAt" IS NULL
                 AND (COALESCE(t."startsAt", t."createdAt"), t."createdAt", t."_id")
                   < (COALESCE(e."startsAt", e."createdAt"), e."createdAt", e."_id")"#,
        )
        .bind(event_id)
        .bind(entry)
        .execute(&deps.pool)
        .await
        .map_err(describe)?;

        let updated: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "ScheduledMaintenance" sm
               SET "currentScheduledMaintenanceStateId" = $2,
                   "updatedAt" = NOW(),
                   "version" = sm."version" + 1
               WHERE sm."_id" = $1
                 AND sm."deletedAt" IS NULL
                 AND sm."currentScheduledMaintenanceStateId" <> $2
                 AND (
                   SELECT t."_id"
                   FROM "ScheduledMaintenanceStateTimeline" t
                   WHERE t."scheduledMaintenanceId" = sm."_id"
                     AND t."projectId" = $3
                     AND t."deletedAt" IS NULL
                   ORDER BY t."startsAt" DESC NULLS LAST, t."createdAt" DESC, t."_id" DESC
                   LIMIT 1
                 ) = $4
               RETURNING sm."_id""#,
        )
        .bind(event_id)
        .bind(state_id)
        .bind(project_id)
        .bind(entry)
        .fetch_optional(&deps.pool)
        .await
        .map_err(describe)?;
        if let Some(updated_id) = updated {
            deps.service
                .announce_update(
                    "ScheduledMaintenance",
                    &[updated_id],
                    &["currentScheduledMaintenanceStateId"],
                )
                .await;
        }
    }

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(id: &str, order: i64, flags: &str) -> Result<StateRow, uuid::Error> {
        Ok(StateRow {
            id: Uuid::parse_str(id)?,
            order,
            flags: [
                flags.contains('s'),
                flags.contains('o'),
                flags.contains('e'),
                flags.contains('r'),
            ],
        })
    }

    #[test]
    fn each_kind_is_read_by_its_flag() {
        let flags: Vec<&str> = BUILT_INS.into_iter().map(BuiltIn::flag).collect();
        assert_eq!(
            flags,
            [
                "isScheduledState",
                "isOngoingState",
                "isEndedState",
                "isResolvedState"
            ]
        );
    }

    /// The list `ScheduledMaintenanceStartUtil` was run on with ts-node, and what it
    /// gave: the ongoing state is the first flagged so from the top, of two in the same
    /// place the one read first, which is the older; a state of the project's own waits
    /// to start below Scheduled and above Ongoing, and is in progress below Ongoing and
    /// above Ended.
    #[test]
    fn states_are_placed_as_node_places_them() -> Result<(), uuid::Error> {
        let completed = state("00000000-0000-4000-8000-000000000007", 7, "r")?;
        let draft = state("00000000-0000-4000-8000-000000000001", 1, "")?;
        let scheduled = state("00000000-0000-4000-8000-000000000002", 2, "s")?;
        let confirmed = state("00000000-0000-4000-8000-000000000003", 3, "")?;
        let ongoing = state("00000000-0000-4000-8000-0000000000b4", 4, "o")?;
        let newer_ongoing = state("00000000-0000-4000-8000-0000000000a4", 4, "o")?;
        let verifying = state("00000000-0000-4000-8000-000000000005", 5, "")?;
        let ended = state("00000000-0000-4000-8000-000000000006", 6, "e")?;
        let archived = state("00000000-0000-4000-8000-000000000008", 8, "")?;
        let states = vec![
            completed,
            draft.clone(),
            scheduled.clone(),
            confirmed.clone(),
            ongoing.clone(),
            newer_ongoing,
            verifying.clone(),
            ended.clone(),
            archived.clone(),
        ];

        assert_eq!(built_in_state(&states, BuiltIn::Ongoing), Some(ongoing.id));
        assert_eq!(built_in_state(&states, BuiltIn::Ended), Some(ended.id));
        assert_eq!(
            built_in_state(std::slice::from_ref(&draft), BuiltIn::Ongoing),
            None
        );

        let own: Vec<(Uuid, bool, bool)> = states
            .iter()
            .filter(|state| state.is_of_its_own())
            .map(|state| {
                let reached = reached_built_in(&states, state);
                (
                    state.id,
                    reached == Some(BuiltIn::Scheduled),
                    reached == Some(BuiltIn::Ongoing),
                )
            })
            .collect();
        assert_eq!(
            own,
            [
                (draft.id, false, false),
                (confirmed.id, true, false),
                (verifying.id, false, true),
                (archived.id, false, false),
            ]
        );
        assert!(!scheduled.is_of_its_own());
        Ok(())
    }
}
