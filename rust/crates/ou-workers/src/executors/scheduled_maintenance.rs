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
use ou_db_pg::CreateBy;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The events read at a time (the job's `BATCH_SIZE`).
const BATCH_SIZE: usize = 500;

/// The most states of a project read at once (`LIMIT_MAX`).
const LIMIT_MAX: i64 = 10_000;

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
/// flagged so, in the list's order.
fn built_in_rows(states: &[StateRow]) -> [Option<&StateRow>; 4] {
    let mut sorted: Vec<&StateRow> = states.iter().collect();
    sorted.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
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

/// Every state of those projects, to place their own states in their lists.
const STATES_OF_PROJECTS_SQL: &str = r#"SELECT _id, "projectId", "order", "isScheduledState",
  "isOngoingState", "isEndedState", "isResolvedState"
FROM "ScheduledMaintenanceState"
WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL"#;

/// A project's states, top first (`getAllScheduledMaintenanceStates`, in the order
/// Node reads a list in: by place, then oldest first).
const STATES_OF_PROJECT_SQL: &str = r#"SELECT _id, "order", "isScheduledState",
  "isOngoingState", "isEndedState", "isResolvedState"
FROM "ScheduledMaintenanceState"
WHERE "projectId" = $1 AND "deletedAt" IS NULL
ORDER BY "order" ASC, "createdAt" ASC
LIMIT $2"#;

/// The state of an event, and its last timeline entry with the state of that.
const STATES_OF_EVENT_SQL: &str = r#"SELECT sm."currentScheduledMaintenanceStateId",
  last."_id", last."scheduledMaintenanceStateId"
FROM "ScheduledMaintenance" sm
LEFT JOIN LATERAL (
  SELECT t."_id", t."scheduledMaintenanceStateId"
  FROM "ScheduledMaintenanceStateTimeline" t
  WHERE t."scheduledMaintenanceId" = sm."_id" AND t."projectId" = $2 AND t."deletedAt" IS NULL
  ORDER BY t."startsAt" DESC NULLS LAST, t."createdAt" DESC
  LIMIT 1) last ON TRUE
WHERE sm."_id" = $1"#;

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
    let rows = sqlx::query(STATES_OF_PROJECTS_SQL)
        .bind(&project_ids)
        .fetch_all(&deps.pool)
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
    notify_subscribers: bool,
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
        r#"SELECT sm._id, sm."projectId", sm."{notify}" AS notify
FROM "ScheduledMaintenance" sm
{join}
WHERE sm."deletedAt" IS NULL
  AND {state_condition}
  AND sm."{due}" < $1
  AND ($2::uuid IS NULL OR sm._id > $2)
ORDER BY sm._id ASC
LIMIT {BATCH_SIZE}"#,
        notify = change.notify_column,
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
                notify_subscribers: row.try_get("notify")?,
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
    let mut target_by_project: HashMap<Uuid, Option<Uuid>> = HashMap::new();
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
                match move_event(deps, change, event, &mut target_by_project).await {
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
/// per project on each run; an event whose project has none is left as it is.
async fn move_event(
    deps: &ExecutorDeps,
    change: &StateChange,
    event: &DueEvent,
    target_by_project: &mut HashMap<Uuid, Option<Uuid>>,
) -> Result<bool, String> {
    let target = match target_by_project.get(&event.project_id) {
        Some(target) => *target,
        None => {
            let states = sqlx::query(STATES_OF_PROJECT_SQL)
                .bind(event.project_id)
                .bind(LIMIT_MAX)
                .fetch_all(&deps.pool)
                .await
                .map_err(describe)?
                .iter()
                .map(StateRow::read)
                .collect::<Result<Vec<_>, _>>()
                .map_err(describe)?;
            let target = built_in_state(&states, change.to);
            target_by_project.insert(event.project_id, target);
            target
        }
    };
    let Some(state_id) = target else {
        return Ok(false);
    };
    change_scheduled_maintenance_state(
        deps,
        event.project_id,
        event.id,
        state_id,
        event.notify_subscribers,
    )
    .await?;
    Ok(true)
}

/// `ScheduledMaintenanceService.changeScheduledMaintenanceState`, as the jobs call
/// it (subscribers not told yet, owners to be told): the project's resources
/// under maintenance are read again everywhere; then, unless the event is in the
/// state already, a timeline entry for the state is written and the event's current
/// state set. An event whose last entry is in the state although it is not itself
/// goes on with that entry: its change was cut in the middle (#17760).
async fn change_scheduled_maintenance_state(
    deps: &ExecutorDeps,
    project_id: Uuid,
    event_id: Uuid,
    state_id: Uuid,
    notify_subscribers: bool,
) -> Result<(), String> {
    bump_cache_generations(
        deps,
        SUPPRESSION_NAMESPACE,
        SUPPRESSION_DESCRIPTION,
        &[project_id.to_string()],
        SUPPRESSION_GENERATION_TTL,
    )
    .await;

    let states: Option<(Uuid, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(STATES_OF_EVENT_SQL)
        .bind(event_id)
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(describe)?;
    let Some((state_of_event, last_entry, last_state)) = states else {
        return Ok(());
    };
    if state_of_event == state_id {
        return Ok(());
    }

    let now = Utc::now();
    let timeline_table = table("ScheduledMaintenanceStateTimeline")?;
    let entry = match last_entry.filter(|_| last_state == Some(state_id)) {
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
    // `ou-workers` runs/tests), close any earlier still-open timeline row and sync
    // `currentScheduledMaintenanceStateId`. When hooks ARE registered, they already
    // stitched `endsAt` and updated `currentScheduledMaintenanceStateId`, so both become no-ops.
    if let Some(entry) = entry {
        sqlx::query(
            r#"UPDATE "ScheduledMaintenanceStateTimeline"
               SET "endsAt" = $2, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "scheduledMaintenanceId" = $1
                 AND "_id" <> $3
                 AND "endsAt" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(event_id)
        .bind(now)
        .bind(entry)
        .execute(&deps.pool)
        .await
        .map_err(describe)?;
    }

    let current_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "currentScheduledMaintenanceStateId"
           FROM "ScheduledMaintenance"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(event_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(describe)?
    .flatten();

    if current_state != Some(state_id) {
        let mut current = Map::new();
        current.insert(
            "currentScheduledMaintenanceStateId".into(),
            json!(state_id.to_string()),
        );
        let event_table = table("ScheduledMaintenance")?;
        deps.service
            .update_one_by_id(event_table, event_id, current, None, &root())
            .await
            .map_err(describe)?;
    }
    Ok(())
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
    /// gave: the ongoing state is the first flagged so from the top, states in the
    /// same place ordered by id ("Ongoing A"); a state of the project's own waits to
    /// start below Scheduled and above Ongoing, and is in progress below Ongoing and
    /// above Ended.
    #[test]
    fn states_are_placed_as_node_places_them() -> Result<(), uuid::Error> {
        let completed = state("00000000-0000-4000-8000-000000000007", 7, "r")?;
        let draft = state("00000000-0000-4000-8000-000000000001", 1, "")?;
        let scheduled = state("00000000-0000-4000-8000-000000000002", 2, "s")?;
        let confirmed = state("00000000-0000-4000-8000-000000000003", 3, "")?;
        let ongoing_b = state("00000000-0000-4000-8000-0000000000b4", 4, "o")?;
        let ongoing_a = state("00000000-0000-4000-8000-0000000000a4", 4, "o")?;
        let verifying = state("00000000-0000-4000-8000-000000000005", 5, "")?;
        let ended = state("00000000-0000-4000-8000-000000000006", 6, "e")?;
        let archived = state("00000000-0000-4000-8000-000000000008", 8, "")?;
        let states = vec![
            completed,
            draft.clone(),
            scheduled.clone(),
            confirmed.clone(),
            ongoing_b,
            ongoing_a.clone(),
            verifying.clone(),
            ended.clone(),
            archived.clone(),
        ];

        assert_eq!(
            built_in_state(&states, BuiltIn::Ongoing),
            Some(ongoing_a.id)
        );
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
